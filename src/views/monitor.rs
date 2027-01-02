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

/// Redis MONITOR live viewer.
///
/// Opens dedicated (non-cached) connections to each master node, sends
/// the `MONITOR` command, and streams the output in real time into a
/// scrollable table.  Supports keyword and command-type filtering, and
/// leaves out what Zedis's own connections send unless asked (#241).
/// The buffer is capped at `MAX_RECORDS` entries.
mod parser;
mod replay;
mod stream;
mod summary;

use crate::helpers::{MonitorAction, get_mono_font_family, group_thousands, saves_files};
use crate::states::{
    LinkProblem, ServerEvent, ServerView, ZedisGlobalStore, ZedisServerState, i18n_common, i18n_hotkeys, i18n_monitor,
    i18n_slowlog_editor, update_app_state_and_save,
};
use gpui::{Entity, Render, SharedString, Subscription, Task, Window, div, prelude::*, px};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, Selectable,
    button::{Button, ButtonGroup},
    checkbox::Checkbox,
    empty::{Empty, EmptyHeader, EmptyTitle},
    h_flex,
    input::{Input, InputEvent, InputState},
    label::Label,
    menu::DropdownMenu,
    table::{DataTable, TableState},
    v_flex,
};
use parser::{COLUMN_KEYS, RAW_LINE_CELL, build_table};
#[cfg(test)]
use parser::{KEY_CELL, parse_monitor_line};
use replay::MonitorReplayViewResult;
use rust_i18n::t;
use std::collections::{HashSet, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use stream::AUTO_STOP_EVENTS_PER_SEC;
use summary::{SampleCap, SampleResult, Sampling};
use web_time::Instant;
#[cfg(test)]
use zedis_core::tally::MonitorTally;
use zedis_ui::{ZedisTextTable, fitted_table, panel_header};

const KEYWORD_INPUT_WIDTH: f32 = 200.0;
/// How long a sample may run, in seconds: what the Sample menu offers.
const SAMPLE_SECONDS: [u64; 3] = [5, 10, 30];
/// How many commands a count-bounded sample may capture before stopping.
const SAMPLE_COUNTS: [u64; 3] = [1_000, 5_000, 10_000];

// ── Main view ────────────────────────────────────────────────────────

pub struct ZedisMonitor {
    server_state: Entity<ZedisServerState>,
    attached_server_id: SharedString,
    table_state: Entity<TableState<ZedisTextTable>>,
    keyword_state: Entity<InputState>,
    monitoring: bool,
    /// Drop inbound batches while true (the MONITOR connections stay up).
    paused: bool,
    /// Set when the stream was cut by the rate guard; shown as a badge
    /// until the next start.
    auto_stopped: bool,
    /// Timestamps of recent ingests for the events/sec badge.
    rate_ticks: VecDeque<Instant>,
    row_count: usize,
    monitor_tasks: Vec<Task<()>>,
    /// A timed sample in progress (the Sample menu): it counts every line it
    /// sees, by client, command and key prefix — all of them, where the
    /// table keeps the last `MAX_RECORDS`.
    sampling: Option<Sampling>,
    /// The last finished sample, until another starts or the server changes.
    sample: Option<SampleResult>,
    /// Show the sample's summary rather than the lines.
    show_summary: bool,
    /// Show the lines Zedis's own connections send. Off by default — on a
    /// quiet server the heartbeat's `INFO` every two seconds was most of the
    /// feed (#241) — and kept in the app state across visits.
    show_own: bool,
    /// Zedis's own connections on each master, as `(node, addr)`, which is
    /// how a `MONITOR` line names its client; read before the first line and
    /// again every `MONITOR_OWN_CLIENTS_REFRESH` while the feed runs.
    own_clients: HashSet<(SharedString, SharedString)>,
    replay_running: bool,
    replay_cancel: Option<Arc<AtomicBool>>,
    replay_result: Option<MonitorReplayViewResult>,
    replay_error: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

impl ZedisMonitor {
    #[cfg(test)]
    pub(crate) fn is_monitoring_for_test(&self) -> bool {
        self.monitoring
    }

    #[cfg(test)]
    pub(crate) fn has_live_tasks_for_test(&self) -> bool {
        !self.monitor_tasks.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn sample_total_for_test(&self) -> Option<u64> {
        self.sample.as_ref().map(|s| s.tally.total())
    }

    #[cfg(test)]
    pub(crate) fn captured_row_count_for_test(&self) -> usize {
        self.row_count
    }

    #[cfg(test)]
    pub(crate) fn seed_live_session_for_test(
        &mut self,
        lines: &[&str],
        sample_cmd_key: Option<(&str, &str, &str)>,
        cx: &mut Context<Self>,
    ) {
        let entries: Vec<_> = lines
            .iter()
            .filter_map(|line| parse_monitor_line(line, "primary").map(|entry| entry.cells()))
            .collect();
        self.table_state.update(cx, |state, _| {
            state.delegate_mut().push_front_batch(entries);
        });
        self.row_count = self.table_state.read(cx).delegate().visible_len();
        let pending = cx
            .background_executor()
            .spawn(async { std::future::pending::<()>().await });
        self.monitor_tasks.push(pending);
        self.monitoring = true;
        if let Some((client, cmd, key)) = sample_cmd_key {
            let mut tally = MonitorTally::default();
            tally.add(client, cmd, Some(key), ":");
            let timer = cx
                .background_executor()
                .spawn(async { std::future::pending::<()>().await });
            self.sampling = Some(Sampling {
                tally,
                cap: SampleCap::Seconds(10),
                started: Instant::now(),
                _timer: timer,
            });
        }
        cx.notify();
    }

    pub fn new(server_state: Entity<ZedisServerState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut subscriptions = Vec::new();
        let delegate = build_table(server_state.clone(), window, cx);
        let table_state = cx.new(|cx| TableState::new(delegate, window, cx));
        let attached_server_id: SharedString = server_state.read(cx).server_id().to_string().into();

        subscriptions.push(cx.subscribe(&server_state, |this, state, event, cx| match event {
            ServerEvent::ConnectionHealthChanged
                if matches!(state.read(cx).link_problem(), Some(LinkProblem::Disconnected)) =>
            {
                this.handle_stop(cx);
            }
            ServerEvent::ServerSelected(new_id) => {
                if !new_id.is_empty() && new_id.as_ref() == this.attached_server_id.as_ref() {
                    return;
                }
                this.attached_server_id = new_id.clone();
                this.handle_stop(cx);
                this.stop_replay(cx);
                // Another server's sample says nothing about this one.
                this.sample = None;
                this.show_summary = false;
                this.replay_result = None;
                this.replay_error = None;
                this.table_state.update(cx, |state, _| state.delegate_mut().clear());
                this.row_count = 0;
                this.auto_stopped = false;
                this.rate_ticks.clear();
                cx.notify();
            }
            _ => {}
        }));

        let keyword_state = cx.new(|cx| {
            InputState::new(window, cx)
                .clean_on_escape()
                .placeholder(i18n_common(cx, "keyword_placeholder"))
        });

        subscriptions.push(cx.subscribe(&keyword_state, |this, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                this.handle_filter(cx);
            }
        }));

        Self {
            server_state,
            attached_server_id,
            table_state,
            keyword_state,
            monitoring: false,
            paused: false,
            auto_stopped: false,
            rate_ticks: VecDeque::new(),
            row_count: 0,
            monitor_tasks: Vec::new(),
            sampling: None,
            sample: None,
            show_summary: false,
            show_own: cx.global::<ZedisGlobalStore>().read(cx).monitor_show_own_commands(),
            own_clients: HashSet::new(),
            replay_running: false,
            replay_cancel: None,
            replay_result: None,
            replay_error: None,
            _subscriptions: subscriptions,
        }
    }

    /// The toggle: what it says is kept for the next visit.
    fn set_show_own(&mut self, show: bool, cx: &mut Context<Self>) {
        self.show_own = show;
        update_app_state_and_save(cx, "monitor_show_own_commands", move |state, _| {
            state.set_monitor_show_own_commands(show)
        });
        cx.notify();
    }

    /// Focus the monitor keyword filter input (`⌘F`).
    pub fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.keyword_state.update(cx, |input, cx| input.focus(window, cx));
    }

    pub(super) fn handle_filter(&mut self, cx: &mut Context<Self>) {
        let keyword = self.keyword_state.read(cx).value().to_string();
        let terms: Vec<String> = keyword.split_whitespace().map(|s| s.to_ascii_lowercase()).collect();
        self.table_state.update(cx, |state, _| {
            let delegate = state.delegate_mut();
            if terms.len() <= 1 {
                delegate.set_row_filter(None);
                delegate.set_filter(&keyword);
            } else {
                delegate.set_filter("");
                delegate.set_row_filter(Some(Rc::new(move |row| {
                    terms.iter().all(|term| {
                        row.iter()
                            .skip(1)
                            .take(COLUMN_KEYS.len() - 1)
                            .any(|cell| cell.to_ascii_lowercase().contains(term.as_str()))
                    })
                })));
            }
        });
        self.row_count = self.table_state.read(cx).delegate().visible_len();
        cx.notify();
    }

    /// Snapshot of the rows the table is currently showing (filtered rows
    /// when a keyword filter is active, the whole ring buffer otherwise).
    pub(super) fn visible_rows_snapshot(&self, cx: &Context<Self>) -> Vec<Vec<SharedString>> {
        self.table_state.read(cx).delegate().visible_rows()
    }

    pub(super) fn handle_clear(&mut self, cx: &mut Context<Self>) {
        self.table_state.update(cx, |state, _| state.delegate_mut().clear());
        self.row_count = 0;
        cx.notify();
    }
}

impl Render for ZedisMonitor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_empty = self.row_count == 0 && !self.monitoring;
        let total = self.table_state.read(cx).delegate().total_len();
        let count_label = if self.row_count == total {
            format!("({})", total)
        } else {
            format!("({}/{})", self.row_count, total)
        };
        let paused = self.paused;
        let sampling = self.sampling.is_some();
        let has_sample = self.sample.is_some();
        let sampling_label = self.sampling.as_ref().map(|sampling| {
            let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
            let text = match sampling.cap {
                SampleCap::Seconds(seconds) => {
                    t!("monitor.sampling_badge", secs = seconds, locale = locale).to_string()
                }
                SampleCap::Commands(max_cmds) => t!(
                    "monitor.sampling_count_badge",
                    done = group_thousands(sampling.tally.total()),
                    max = group_thousands(max_cmds),
                    locale = locale
                )
                .to_string(),
            };
            SharedString::from(text)
        });
        let show_summary = self.show_summary && has_sample;
        let rate = self.events_per_sec();
        let rate_label: Option<SharedString> = if self.monitoring && !paused && rate > 0.05 {
            Some(format!("{rate:.1}/s").into())
        } else {
            None
        };

        v_flex()
            .size_full()
            .overflow_hidden()
            // Monospace cascades to the command stream + filter/toolbar text.
            .font_family(get_mono_font_family())
            // Toolbar. One row where it fits; where it does not, the
            // controls drop to a second row instead of running off the edge.
            .child(
                panel_header()
                    .justify_between()
                    .child(
                        h_flex()
                            .flex_none()
                            .gap_2()
                            .items_center()
                            .child(Icon::new(IconName::Activity))
                            .child(Label::new(i18n_monitor(cx, "title")).text_color(cx.theme().foreground))
                            .child(
                                Label::new(count_label)
                                    .text_color(cx.theme().muted_foreground)
                                    .text_sm(),
                            )
                            .when(self.monitoring && !paused && !sampling, |this| {
                                this.child(
                                    Label::new(i18n_monitor(cx, "monitoring"))
                                        .text_color(cx.theme().green)
                                        .text_sm(),
                                )
                            })
                            .when_some(sampling_label, |this, label| {
                                this.child(Label::new(label).text_color(cx.theme().green).text_sm())
                            })
                            .when(self.sample.is_some() && !sampling, |this| {
                                this.child(
                                    ButtonGroup::new("monitor-view-switch")
                                        .compact()
                                        .outline()
                                        .child(
                                            Button::new("monitor-view-summary")
                                                .label(i18n_monitor(cx, "view_summary"))
                                                .selected(show_summary),
                                        )
                                        .child(
                                            Button::new("monitor-view-lines")
                                                .label(i18n_monitor(cx, "view_lines"))
                                                .selected(!show_summary),
                                        )
                                        .on_click(cx.listener(|this, clicks: &Vec<usize>, _window, cx| {
                                            if let Some(ix) = clicks.first() {
                                                this.show_summary = *ix == 0;
                                                cx.notify();
                                            }
                                        })),
                                )
                            })
                            .when_some(rate_label, |this, r| {
                                // Warn as the stream approaches the auto-stop
                                // threshold so the cut-off isn't a surprise.
                                this.child(Label::new(r).text_xs().text_color(
                                    if rate > AUTO_STOP_EVENTS_PER_SEC * 0.5 {
                                        cx.theme().warning
                                    } else {
                                        cx.theme().muted_foreground
                                    },
                                ))
                            })
                            .when(paused, |this| {
                                this.child(
                                    Label::new(i18n_monitor(cx, "paused_badge"))
                                        .text_xs()
                                        .text_color(cx.theme().yellow),
                                )
                            })
                            .when(self.auto_stopped && !self.monitoring, |this| {
                                this.child(
                                    Label::new(i18n_monitor(cx, "auto_stopped_badge"))
                                        .text_xs()
                                        .text_color(cx.theme().warning),
                                )
                            })
                            .map(|this| {
                                let state = self.server_state.read(cx);
                                let supports_hotkeys = state.supports_view(ServerView::Hotkeys);
                                let supports_slowlog = state.supports_view(ServerView::Slowlog);
                                if !supports_hotkeys && !supports_slowlog {
                                    return this;
                                }
                                this.child(
                                    Label::new(i18n_common(cx, "see_also"))
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground),
                                )
                                .when(supports_hotkeys, |this| {
                                    this.child(
                                        Button::new("monitor-goto-hotkeys")
                                            .ghost()
                                            .icon(Icon::new(IconName::Flame))
                                            .label(i18n_hotkeys(cx, "title"))
                                            .on_click(|_, _w, cx| {
                                                cx.update_global::<ZedisGlobalStore, ()>(|store, cx| {
                                                    store.update(cx, |state, cx| {
                                                        state.go_to_view(ServerView::Hotkeys, cx);
                                                    });
                                                });
                                            }),
                                    )
                                })
                                .when(supports_slowlog, |this| {
                                    this.child(
                                        Button::new("monitor-goto-slowlog")
                                            .ghost()
                                            .icon(Icon::new(IconName::Snail))
                                            .label(i18n_slowlog_editor(cx, "panel_title"))
                                            .on_click(|_, _w, cx| {
                                                cx.update_global::<ZedisGlobalStore, ()>(|store, cx| {
                                                    store.update(cx, |state, cx| {
                                                        state.go_to_view(ServerView::Slowlog, cx);
                                                    });
                                                });
                                            }),
                                    )
                                })
                            }),
                    )
                    .child(
                        h_flex()
                            .flex_none()
                            .gap_2()
                            .items_center()
                            .child(
                                Input::new(&self.keyword_state)
                                    .w(px(KEYWORD_INPUT_WIDTH))
                                    .cleanable(true),
                            )
                            // The other filter: an unticked box is how the
                            // feed says it is filtered.
                            .child(
                                Checkbox::new("monitor-show-own")
                                    .label(i18n_monitor(cx, "show_own"))
                                    .tooltip(i18n_monitor(cx, "show_own_tooltip"))
                                    .checked(self.show_own)
                                    .on_click(cx.listener(|this, checked: &bool, _window, cx| {
                                        this.set_show_own(*checked, cx);
                                    })),
                            )
                            .when(!self.monitoring, |this| {
                                this.child(
                                    Button::new("start-monitor")
                                        .outline()
                                        .icon(Icon::new(IconName::Zap))
                                        .label(i18n_monitor(cx, "start"))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.confirm_start(None, window, cx);
                                        })),
                                )
                                .child(
                                    Button::new("sample-monitor")
                                        .outline()
                                        .icon(Icon::new(IconName::Clock3))
                                        .label(i18n_monitor(cx, "sample"))
                                        .tooltip(i18n_monitor(cx, "sample_tooltip"))
                                        .dropdown_menu(move |menu, _window, cx| {
                                            let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
                                            let menu = SAMPLE_SECONDS.iter().fold(menu, |menu, seconds| {
                                                let label = t!("monitor.sample_secs", secs = seconds, locale = locale)
                                                    .to_string();
                                                menu.menu(label, Box::new(MonitorAction::Sample(*seconds)))
                                            });
                                            SAMPLE_COUNTS.iter().fold(menu.separator(), |menu, cmds| {
                                                let label = t!(
                                                    "monitor.sample_cmds",
                                                    cmds = group_thousands(*cmds),
                                                    locale = locale
                                                )
                                                .to_string();
                                                menu.menu(label, Box::new(MonitorAction::SampleCount(*cmds)))
                                            })
                                        }),
                                )
                            })
                            .when(self.monitoring && !sampling, |this| {
                                this.child(
                                    Button::new("pause-monitor")
                                        .outline()
                                        .label(if paused {
                                            i18n_monitor(cx, "resume")
                                        } else {
                                            i18n_monitor(cx, "pause")
                                        })
                                        .tooltip(i18n_monitor(cx, "pause_tooltip"))
                                        .on_click(cx.listener(|this, _, _window, cx| {
                                            this.toggle_pause(cx);
                                        })),
                                )
                            })
                            .when(self.monitoring, |this| {
                                this.child(
                                    Button::new("stop-monitor")
                                        .outline()
                                        .icon(Icon::new(IconName::X))
                                        .label(i18n_monitor(cx, "stop"))
                                        .on_click(cx.listener(|this, _, _window, cx| {
                                            this.handle_stop(cx);
                                        })),
                                )
                            })
                            .when(saves_files() && (total > 0 || has_sample), |this| {
                                this.child(
                                    Button::new("monitor-export")
                                        .outline()
                                        .icon(Icon::new(IconName::Download))
                                        .label(i18n_common(cx, "export"))
                                        .dropdown_menu(move |menu, _window, cx| {
                                            let menu = if total > 0 {
                                                menu.menu(
                                                    i18n_common(cx, "export_csv"),
                                                    Box::new(MonitorAction::ExportCsv),
                                                )
                                                .menu(
                                                    i18n_common(cx, "export_json"),
                                                    Box::new(MonitorAction::ExportJson),
                                                )
                                            } else {
                                                menu
                                            };
                                            if has_sample {
                                                let menu = if total > 0 { menu.separator() } else { menu };
                                                menu.menu(
                                                    i18n_monitor(cx, "export_summary_csv"),
                                                    Box::new(MonitorAction::ExportSummaryCsv),
                                                )
                                                .menu(
                                                    i18n_monitor(cx, "export_summary_json"),
                                                    Box::new(MonitorAction::ExportSummaryJson),
                                                )
                                            } else {
                                                menu
                                            }
                                        }),
                                )
                            })
                            .child(
                                Button::new("monitor-replay-btn")
                                    .outline()
                                    .icon(Icon::new(IconName::Zap))
                                    .label(i18n_monitor(cx, "replay_button"))
                                    .tooltip(i18n_monitor(cx, "replay_tooltip"))
                                    .disabled(total == 0 || self.monitoring || self.replay_running)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_replay_dialog(window, cx);
                                    })),
                            )
                            .child(
                                Button::new("clear-monitor")
                                    .outline()
                                    .icon(Icon::new(IconName::Eraser))
                                    .label(i18n_monitor(cx, "clear"))
                                    .disabled(total == 0)
                                    .on_click(cx.listener(|this, _, _window, cx| {
                                        this.handle_clear(cx);
                                    })),
                            ),
                    ),
            )
            .when(
                self.replay_running || self.replay_result.is_some() || self.replay_error.is_some(),
                |this| this.child(self.render_replay_banner(cx)),
            )
            // Table body
            .child(
                div()
                    .flex_1()
                    .w_full()
                    .min_h_0()
                    .when(show_summary, |this| this.child(self.render_summary(window, cx)))
                    .when(is_empty && !show_summary, |this| {
                        this.child(Empty::new().size_full().header(
                            EmptyHeader::new().title(EmptyTitle::new().child(
                                Label::new(i18n_monitor(cx, "no_data")).text_color(cx.theme().muted_foreground),
                            )),
                        ))
                    })
                    .when(!is_empty && !show_summary, |this| {
                        this.child(fitted_table(
                            &self.table_state,
                            DataTable::new(&self.table_state)
                                .bordered(false)
                                .scrollbar_visible(true, true),
                        ))
                    }),
            )
            // The toolbar Export dropdown dispatches these; handle them
            // here on the panel root (same pattern as the slow-log panel).
            .on_action(cx.listener(|this, event: &MonitorAction, window, cx| match event {
                MonitorAction::ExportCsv => this.export_csv(cx),
                MonitorAction::ExportJson => this.export_json(cx),
                MonitorAction::ExportSummaryCsv => this.export_summary_csv(cx),
                MonitorAction::ExportSummaryJson => this.export_summary_json(cx),
                MonitorAction::Sample(seconds) => this.confirm_start(Some(SampleCap::Seconds(*seconds)), window, cx),
                MonitorAction::SampleCount(cmds) => this.confirm_start(Some(SampleCap::Commands(*cmds)), window, cx),
            }))
            .into_any_element()
    }
}

impl Drop for ZedisMonitor {
    fn drop(&mut self) {
        self.monitor_tasks.clear();
        if let Some(cancel) = self.replay_cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::replay::MonitorReplayDialog;
    use super::summary::{SampleResult, build_summary_csv, build_summary_json, format_csv_export};
    use super::{KEY_CELL, RAW_LINE_CELL, ZedisMonitor, parse_monitor_line};
    use crate::connection::{RedisServer, get_servers, partition_replay_entries, set_servers_cache};
    use crate::helpers::DEFAULT_UI_FONT_SIZE;
    use crate::states::ZedisServerState;
    use crate::test_support::{hold_the_server_list, init_ui};
    use gpui::{AppContext, TestAppContext, px, size};
    use gpui_kit::component::{Root, Theme};
    use gpui_kit::test::TestWindowExt;
    use std::time::Duration;
    use zedis_core::tally::MonitorTally;

    struct ServerCacheGuard(Vec<RedisServer>);

    impl Drop for ServerCacheGuard {
        fn drop(&mut self) {
            set_servers_cache(std::mem::take(&mut self.0));
        }
    }

    #[test]
    fn summary_exports_include_1d_and_2d_dimensions() {
        let mut tally = MonitorTally::default();
        tally.add("10.0.0.1:5000", "GET", Some("user:42"), ":");
        tally.add("10.0.0.1:5000", "GET", Some("user:43"), ":");
        tally.add("10.0.0.2:6000", "SET", Some("session:1"), ":");
        let sample = SampleResult {
            tally,
            elapsed: Duration::from_secs(2),
            cut_short: false,
        };

        let csv = build_summary_csv(&sample);
        assert!(csv.contains("dimension,name,count,share_pct"));
        assert!(csv.contains("command_prefix,GET user:*,2,66.7%"));
        assert!(csv.contains("client_command,10.0.0.1:5000 GET,2,66.7%"));

        let json: serde_json::Value = serde_json::from_str(&build_summary_json(&sample)).expect("valid json");
        assert_eq!(json["total_commands"], 3);
        assert_eq!(json["command_prefixes"][0]["name"], "GET user:*");
        assert_eq!(json["client_commands"][0]["name"], "10.0.0.1:5000 GET");
    }

    #[test]
    fn raw_line_cell_preserves_replay_quoting_without_leaking_to_csv() {
        let raw = r#"1700000001.250 [0 127.0.0.1:5000] "get" "user key" """#;
        let entry = parse_monitor_line(raw, "primary").expect("valid monitor line");
        let cells = entry.cells();
        assert_eq!(cells.len(), KEY_CELL + 1);
        assert_eq!(cells[RAW_LINE_CELL].as_ref(), raw);
        assert_eq!(cells[KEY_CELL].as_ref(), "user key");

        let (entries, skipped) = partition_replay_entries(&[cells[RAW_LINE_CELL].to_string()]);
        assert_eq!(skipped, 0);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].timestamp_ms, Some(1_700_000_001_250));
        assert_eq!(entries[0].command, "GET");
        assert_eq!(entries[0].args, vec!["user key".to_string(), String::new()]);

        let csv = format_csv_export(&[cells]);
        assert!(csv.starts_with("timestamp,node,db,client,command,args\r\n"));
        assert!(!csv.contains("1700000001.250"));
    }

    #[gpui::test]
    fn captured_replay_lines_and_dialog_filter_prod_targets(cx: &mut TestAppContext) {
        init_ui(cx);
        cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(DEFAULT_UI_FONT_SIZE)));
        let _list = hold_the_server_list();
        let _guard = ServerCacheGuard(get_servers().unwrap_or_default());
        set_servers_cache(vec![
            RedisServer {
                id: "prod-red".into(),
                name: "Prod Red".into(),
                host: "127.0.0.1".into(),
                port: 6379,
                tag_color: Some("red".into()),
                ..Default::default()
            },
            RedisServer {
                id: "prod-mag".into(),
                name: "Prod Mag".into(),
                host: "127.0.0.1".into(),
                port: 6380,
                tag_color: Some("magenta".into()),
                ..Default::default()
            },
            RedisServer {
                id: "staging-teal".into(),
                name: "Staging".into(),
                host: "127.0.0.1".into(),
                port: 6381,
                tag_color: Some("teal".into()),
                ..Default::default()
            },
            RedisServer {
                id: "dev-local".into(),
                name: "Local".into(),
                host: "127.0.0.1".into(),
                port: 6382,
                tag_color: None,
                ..Default::default()
            },
        ]);

        let server_state = cx.new(|_| ZedisServerState::default());
        let mut view = None;
        let handle = cx.open_window(size(px(900.), px(720.)), |window, cx| {
            let panel = cx.new(|cx| ZedisMonitor::new(server_state.clone(), window, cx));
            view = Some(panel.clone());
            Root::new(panel, window, cx)
        });
        cx.run_until_parked();
        let panel = view.expect("monitor view opened");
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let kw_id = ("input", panel.read(cx).keyword_state.entity_id());
            assert_eq!(window.find(kw_id).bounds().size.height, px(28.));
            assert!(window.try_find("monitor-back").is_none());
            for id in ["start-monitor", "sample-monitor", "monitor-replay-btn", "clear-monitor"] {
                assert_eq!(window.find(id).bounds().size.height, px(28.), "{id}");
            }
        })
        .expect("monitor window open");

        let older = r#"1700000001.000 [0 10.0.0.1:5000] "get" "user key""#;
        let newer = r#"1700000002.500 [0 10.0.0.1:5000] "set" "write:k" "v""#;
        let older_entry = parse_monitor_line(older, "n1").expect("older");
        let newer_entry = parse_monitor_line(newer, "n1").expect("newer");

        panel.update(cx, |this, cx| {
            this.table_state.update(cx, |state, _| {
                state
                    .delegate_mut()
                    .push_front_batch(vec![older_entry.cells(), newer_entry.cells()]);
            });
            let lines = this.captured_replay_lines(cx);
            assert_eq!(lines, vec![older.to_string(), newer.to_string()]);
        });

        let dialog = MonitorReplayDialog::new("dev-local", 1, 1);
        let ids: Vec<&str> = dialog.servers.iter().map(|(id, _)| id.as_ref()).collect();
        assert_eq!(ids, vec!["dev-local", "staging-teal"]);
        assert_eq!(
            dialog.selected_target().map(|(id, _)| id.to_string()),
            Some("dev-local".into())
        );
    }

    #[gpui::test]
    fn open_key_preserves_spaces_skips_non_key_cmds_and_pause_on_leave_keeps_sample(cx: &mut TestAppContext) {
        init_ui(cx);
        cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(DEFAULT_UI_FONT_SIZE)));
        let server_state = cx.new(|_| ZedisServerState::default());

        let mut view = None;
        let handle = cx.open_window(size(px(1200.), px(720.)), |window, cx| {
            let panel = cx.new(|cx| ZedisMonitor::new(server_state.clone(), window, cx));
            view = Some(panel.clone());
            Root::new(panel, window, cx)
        });
        cx.run_until_parked();
        let panel = view.expect("monitor opened");

        // Push PING first (ends at row 1) and GET with space-containing key second (row 0 at front).
        panel.update(cx, |this, cx| {
            this.seed_live_session_for_test(
                &[
                    r#"1700000001.000 [0 10.0.0.1:5000] "ping" "hello""#,
                    r#"1700000002.000 [3 10.0.0.1:5000] "get" "user profile:1""#,
                ],
                Some(("10.0.0.1:5000", "GET", "user profile:1")),
                cx,
            );
        });
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            // Row 0 (`GET "user profile:1"`) exposes the hover jump action; Row 1 (`PING`) does not.
            assert!(window.try_find("text-td-action-0-5-0").is_some());
            assert!(window.try_find("text-td-action-1-5-0").is_none());
            window.within(("row", 0usize)).hover(("table-cell", 5usize), cx);
            window.click("text-td-action-0-5-0", cx);
        })
        .expect("window open");
        cx.run_until_parked();
        assert_eq!(
            server_state.read_with(cx, |s, _| s.key().map(|k| k.to_string())),
            Some("user profile:1".to_string())
        );

        panel.update(cx, |this, cx| {
            assert!(this.is_monitoring_for_test());
            assert!(this.has_live_tasks_for_test());
            this.pause_on_leave(cx);
            assert!(!this.is_monitoring_for_test());
            assert!(!this.has_live_tasks_for_test());
            assert_eq!(this.captured_row_count_for_test(), 2);
            assert_eq!(this.sample_total_for_test(), Some(1));
        });
    }
}
