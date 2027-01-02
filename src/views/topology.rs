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

//! Cluster / Sentinel topology operations panel.
//!
//! Detects the active server's deployment mode (Cluster / Sentinel /
//! Standalone) from `nodes_description().server_type` and renders
//! per-mode content:
//!   * Cluster: four tabs — **Nodes** (FAILOVER/MEET/FORGET/REPLICATE),
//!     **Slots** (hash-slot map, in-flight migrations with a
//!     `SETSLOT … STABLE` repair for one that never finished, and
//!     `ADDSLOTS` for slots no master owns), **Load**
//!     (per-master memory/OPS heatmap), **Reshard** (plan + execute
//!     slot moves, and a whole-cluster rebalance). Reshard takes the
//!     Valkey 9 route when the server has it — `CLUSTER MIGRATESLOTS`
//!     hands whole slots to the servers, which then own the job — and
//!     the app's own `SETSLOT` + `MIGRATE` loop otherwise. Slot ownership comes from the heartbeat
//!     `ClusterSlotMap`; load is polled separately.
//!   * Sentinel: monitored-master list with per-master
//!     `Force Failover` / `Reset` / `Remove` buttons; replica rows
//!     are read-only because Sentinel ops target by master name.
//!   * Standalone: the primary / replica link from the heartbeat's
//!     `INFO replication` — this server with its replicas (each with a
//!     `FAILOVER` button, Redis 6.2+) or under the primary it follows —
//!     plus `REPLICAOF host port` / `REPLICAOF NO ONE`. Those three live
//!     here and nowhere else: a Sentinel undoes a hand-made REPLICAOF and
//!     a cluster refuses it (ADR 6).
//!   * Unknown: localized placeholder text only.
//!
//! All destructive commands route through `ZedisDialog::new_alert`, with
//! the body run through `escalate_dangerous_body` so production-tagged
//! servers get the escalated warning.

use crate::connection::{
    AtomicSlotMigration, CLUSTER_HASH_SLOTS, Capability, ClusterSlotMap, FAILOVER_TIMEOUT_MS, NodeHealth,
    RebalanceMove, ReplicationRole, SentinelMaster, ServerCommand, ServerDb, SlotStatMetric, SlotStatRow,
    account_is_read_only_on, cluster_slot_stats, floors, get_server, group_slot_ranges, slots_in_ranges,
    unassigned_slot_ranges,
};
use crate::error::Error;
use crate::helpers::{
    format_lag_bytes, get_mono_font_family, group_thousands, humanize_keystroke, pacing, topology_heat_color,
    topology_master_color,
};
use crate::states::{
    ClusterMasterRanges, ClusterNodeLoad, HINT_TOPOLOGY, RebalanceLeg, ReplicaInfo, ServerEvent, ZedisGlobalStore,
    ZedisServerState, dialog_button_props, escalate_dangerous_body, fetch_cluster_node_loads, fetch_slot_migrations,
    i18n_common, i18n_hints, i18n_topology, plan_cluster_rebalance_moves, plan_cluster_reshard,
    source_owners_for_slots, update_app_state_and_save_quiet,
};
use crate::views::{ZedisSentinelMonitorDialog, ZedisSentinelSetDialog, focus_button, unavailable_chip};
use gpui::{Entity, Hsla, SharedString, Subscription, Task, Window, div, prelude::*, px, rems};
use gpui_kit::TestSupportExt;
use gpui_kit::assets::IconName;
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, Selectable, Sizable, StyledExt, WindowExt,
    alert::Alert,
    button::{Button, ButtonVariants},
    empty::{Empty, EmptyContent, EmptyHeader, EmptyTitle},
    h_flex,
    input::{Input, InputState},
    label::Label,
    progress::Progress,
    tag::Tag,
    v_flex,
};
use tracing::info;
use zedis_ui::{ZedisDialog, panel_header, panel_subbar};

// One module per mode, and per tab of the cluster mode — the three modes
// never render together (ADR 6), so they never needed to share a file.
mod cluster_load;
mod cluster_nodes;
mod cluster_reshard;
mod cluster_slots;
mod replication;
mod sentinel;

/// Shorten a cluster node id for display (first 8 hex chars).
fn short_node_id(id: &str) -> String {
    id.chars().take(8).collect()
}

/// Colour the role glyph: master green, fail red, replica muted.
fn role_marker_color(marker: &str, muted: Hsla, success: Hsla, danger: Hsla) -> Hsla {
    match marker {
        "●" => success,
        "✗" => danger,
        _ => muted,
    }
}

/// Strip optional `@busport` so CLUSTER NODES addresses match INFO replication.
fn addr_key(addr: &str) -> &str {
    addr.split('@').next().unwrap_or(addr)
}

/// Find live lag for a topology replica address.
fn lag_for_addr<'a>(replicas: &'a [ReplicaInfo], addr: &str) -> Option<&'a ReplicaInfo> {
    let key = addr_key(addr);
    replicas.iter().find(|r| addr_key(r.addr.as_ref()) == key)
}

fn master_color(index: usize, dark: bool) -> Hsla {
    topology_master_color(index, dark)
}

/// Heat colour: low → green, mid → amber, high → red (ratio in 0..=1).
fn heat_color(ratio: f32, dark: bool) -> Hsla {
    topology_heat_color(ratio, dark)
}

/// Three deployment shapes Redis exposes — mutually exclusive per
/// connection. `Unknown` is the transient state before the first INFO.
#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
enum TopologyMode {
    #[default]
    Unknown,
    Standalone,
    Cluster,
    Sentinel,
}

/// Cluster sub-panel.
#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
enum ClusterTab {
    #[default]
    Nodes,
    Slots,
    Load,
    Reshard,
}

pub struct ZedisTopology {
    server_state: Entity<ZedisServerState>,
    mode: TopologyMode,
    /// `SENTINEL MASTERS` asked for once per visit / server; cleared on a
    /// server switch so the next Sentinel entry loads its own.
    sentinel_info_requested: bool,
    cluster_tab: ClusterTab,
    // Nodes tab forms.
    meet_input: Entity<InputState>,
    replicate_target_input: Entity<InputState>,
    replicate_master_input: Entity<InputState>,
    /// Standalone: the `REPLICAOF host port` target.
    replicaof_input: Entity<InputState>,
    /// Cluster: which master the unowned slots are handed to.
    addslots_target_input: Entity<InputState>,
    /// Inline validation for the Meet / Replicate / Replicate-from forms.
    form_error: Option<SharedString>,
    // Reshard wizard inputs.
    reshard_source_input: Entity<InputState>,
    reshard_target_input: Entity<InputState>,
    reshard_count_input: Entity<InputState>,
    planned_slots: Vec<u16>,
    plan_error: Option<SharedString>,
    /// True while a reshard batch is in flight (Execute confirmed → done/fail).
    reshard_running: bool,
    /// Valkey 9 atomic migrations reported by every master, tagged with
    /// the node they were read from. Polled only while the Reshard tab is
    /// open on a server that has them.
    slot_migrations: Vec<(String, AtomicSlotMigration)>,
    slot_migrations_task: Option<Task<()>>,
    /// The even-out plan, and whether it has been computed at all — an
    /// empty plan after planning means "already balanced", which is a
    /// different thing from "not planned yet".
    rebalance_plan: Vec<RebalanceMove>,
    rebalance_planned: bool,
    // Load heatmap.
    node_loads: Vec<ClusterNodeLoad>,
    load_error: Option<SharedString>,
    load_metric: LoadMetric,
    load_poll_task: Option<Task<()>>,
    // Per-slot usage (CLUSTER SLOT-STATS, Redis 8.2) on the Slots tab.
    /// `None` until the first fetch answers (or after a refresh cleared it).
    slot_stats: Option<Vec<SlotStatRow>>,
    slot_stats_error: Option<SharedString>,
    slot_stats_metric: SlotStatMetric,
    slot_stats_task: Option<Task<()>>,
    /// First visit ever (HINT_TOPOLOGY not yet dismissed) — show the one-time
    /// intro banner. Local so closing it repaints without waiting for the
    /// async state save.
    show_first_visit_hint: bool,
    _subscriptions: Vec<Subscription>,
}

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
enum LoadMetric {
    #[default]
    Memory,
    Ops,
    Clients,
    Keys,
}

impl ZedisTopology {
    pub fn new(server_state: Entity<ZedisServerState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let meet_input = cx.new(|cx| InputState::new(window, cx).placeholder(i18n_topology(cx, "meet_placeholder")));
        let replicate_target_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n_topology(cx, "replicate_target_placeholder")));
        let replicate_master_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n_topology(cx, "replicate_master_placeholder")));
        let replicaof_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n_topology(cx, "repl_make_replica_placeholder")));
        let addslots_target_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n_topology(cx, "slots_assign_placeholder")));
        let reshard_source_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n_topology(cx, "reshard_source_placeholder")));
        let reshard_target_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n_topology(cx, "reshard_target_placeholder")));
        let reshard_count_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n_topology(cx, "reshard_count_placeholder")));

        let subscriptions = vec![cx.subscribe(&server_state, |this, _state, event, cx| {
            // Live reshard ticks: mirror the server state's in-flight flag
            // (Some → running, None → finished) and repaint the bar.
            if matches!(event, ServerEvent::ClusterReshardProgress) {
                this.reshard_running = this.server_state.read(cx).reshard_progress().is_some();
                cx.notify();
            }
            if matches!(event, ServerEvent::SentinelInfoUpdated) {
                cx.notify();
            }
            if matches!(event, ServerEvent::ServerSelected(_)) {
                this.sentinel_info_requested = false;
                // Slot statistics are the last cluster's: drop them (and a
                // fetch still on its way for it) so the Slots tab asks the
                // new one instead of showing the old numbers.
                this.slot_stats = None;
                this.slot_stats_task = None;
                this.slot_stats_error = None;
                this.slot_migrations.clear();
            }
            if matches!(
                event,
                ServerEvent::ServerRedisInfoUpdated | ServerEvent::ServerSelected(_)
            ) {
                this.detect_mode(cx);
                this.ensure_sentinel_info(cx);
                // Drop the in-flight flag once the reshard has actually
                // reported completion (progress cleared) — not on every
                // heartbeat INFO tick, which used to reset it mid-run.
                if this.reshard_running && this.server_state.read(cx).reshard_progress().is_none() {
                    this.reshard_running = false;
                }
                if this.mode == TopologyMode::Cluster {
                    this.ensure_load_poll(cx);
                    // Re-fetched after a switch dropped them, if showing.
                    this.ensure_slot_stats(cx);
                    // The version only lands with the first INFO, so a
                    // Reshard tab opened before that starts polling here.
                    this.ensure_slot_migration_poll(cx);
                }
                cx.notify();
            }
        })];

        let mut this = Self {
            server_state,
            mode: TopologyMode::Unknown,
            sentinel_info_requested: false,
            cluster_tab: ClusterTab::Nodes,
            meet_input,
            replicate_target_input,
            replicate_master_input,
            replicaof_input,
            addslots_target_input,
            form_error: None,
            reshard_source_input,
            reshard_target_input,
            reshard_count_input,
            planned_slots: Vec::new(),
            plan_error: None,
            reshard_running: false,
            slot_migrations: Vec::new(),
            slot_migrations_task: None,
            rebalance_plan: Vec::new(),
            rebalance_planned: false,
            node_loads: Vec::new(),
            load_error: None,
            load_metric: LoadMetric::Memory,
            load_poll_task: None,
            slot_stats: None,
            slot_stats_error: None,
            slot_stats_metric: SlotStatMetric::default(),
            slot_stats_task: None,
            show_first_visit_hint: !cx.global::<ZedisGlobalStore>().read(cx).hint_dismissed(HINT_TOPOLOGY),
            _subscriptions: subscriptions,
        };
        this.detect_mode(cx);
        this.ensure_sentinel_info(cx);
        if this.mode == TopologyMode::Cluster {
            this.ensure_load_poll(cx);
        }
        info!("Creating new topology view");
        this
    }

    fn detect_mode(&mut self, cx: &mut Context<Self>) {
        let desc = self.server_state.read(cx).nodes_description();
        self.mode = match desc.server_type.as_ref() {
            "Cluster" => TopologyMode::Cluster,
            "Sentinel" => TopologyMode::Sentinel,
            "Standalone" => TopologyMode::Standalone,
            _ => TopologyMode::Unknown,
        };
    }

    fn can_cluster_write(&self, cx: &Context<Self>) -> bool {
        self.server_state.read(cx).can(Capability::ClusterWrite)
    }

    fn can_sentinel_write(&self, cx: &Context<Self>) -> bool {
        self.server_state.read(cx).can(Capability::SentinelWrite)
    }

    fn can_replication_write(&self, cx: &Context<Self>) -> bool {
        self.server_state.read(cx).can(Capability::ReplicationWrite)
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.server_state.update(cx, |state, cx| {
            state.refresh_redis_info(cx);
            if self.mode == TopologyMode::Sentinel {
                state.load_sentinel_masters(cx);
            }
        });
        // Force load re-sample on next poll cycle by clearing cache.
        if self.mode == TopologyMode::Cluster {
            self.node_loads.clear();
            self.load_poll_task = None;
            self.ensure_load_poll(cx);
            self.slot_stats = None;
            self.slot_stats_task = None;
            self.ensure_slot_stats(cx);
        }
        cx.notify();
    }

    fn set_cluster_tab(&mut self, tab: ClusterTab, cx: &mut Context<Self>) {
        self.cluster_tab = tab;
        if tab == ClusterTab::Load {
            self.ensure_load_poll(cx);
        } else {
            // Dropping the task cancels the poll loop (and its in-flight
            // sample) the moment the heatmap is no longer visible.
            self.load_poll_task = None;
        }
        if tab == ClusterTab::Slots {
            self.ensure_slot_stats(cx);
        }
        if tab == ClusterTab::Reshard {
            self.ensure_slot_migration_poll(cx);
        } else {
            self.slot_migrations_task = None;
        }
        cx.notify();
    }

    fn render_cluster_tabs(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let tabs = [
            (ClusterTab::Nodes, "tab_nodes"),
            (ClusterTab::Slots, "tab_slots"),
            (ClusterTab::Load, "tab_load"),
            (ClusterTab::Reshard, "tab_reshard"),
        ];
        let mut row = h_flex().gap_1().items_center().flex_1();
        for (tab, key) in tabs {
            let active = self.cluster_tab == tab;
            let label = i18n_topology(cx, key);
            row = row.child(
                Button::new(SharedString::from(format!("topo-tab-{key}")))
                    .ghost()
                    .selected(active)
                    .small()
                    .label(label)
                    .on_click(cx.listener(move |this, _, _window, cx| {
                        this.set_cluster_tab(tab, cx);
                    })),
            );
        }
        h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap_2()
            .child(row)
            .child(
                Button::new("topo-refresh")
                    .outline()
                    .small()
                    .icon(Icon::new(IconName::RotateCw))
                    .tooltip(i18n_topology(cx, "refresh_tooltip"))
                    .on_click(cx.listener(|this, _, _window, cx| this.refresh(cx))),
            )
            .into_any_element()
    }

    fn render_readonly_banner(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        if self.can_cluster_write(cx) {
            return None;
        }
        Some(
            Alert::warning("topology-readonly-banner", i18n_topology(cx, "readonly_banner"))
                .small()
                .into_any_element(),
        )
    }

    fn render_cluster_body(&mut self, window: &mut Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        let body = match self.cluster_tab {
            ClusterTab::Nodes => self.render_nodes_tab(window, cx),
            ClusterTab::Slots => self.render_slots_tab(window, cx),
            ClusterTab::Load => self.render_load_tab(window, cx),
            ClusterTab::Reshard => self.render_reshard_tab(window, cx),
        };
        let mut col = v_flex().w_full().gap_3();
        if let Some(banner) = self.render_readonly_banner(cx) {
            col = col.child(banner);
        }
        col.child(body).into_any_element()
    }
}

/// `host:port` for the REPLICAOF / FAILOVER forms — an IPv6 host may be
/// bracketed (`[::1]:6379`).
fn parse_host_port(value: &str) -> Option<(String, u16)> {
    let (host, port) = value.trim().rsplit_once(':')?;
    let host = host.trim().trim_start_matches('[').trim_end_matches(']');
    if host.is_empty() {
        return None;
    }
    let port: u16 = port.trim().parse().ok()?;
    (port > 0).then(|| (host.to_string(), port))
}

impl Render for ZedisTopology {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = i18n_topology(cx, "title");
        let muted = cx.theme().muted_foreground;

        let body: gpui::AnyElement = match self.mode {
            TopologyMode::Cluster => self.render_cluster_body(window, cx),
            TopologyMode::Sentinel => self.render_sentinel_body(window, cx),
            TopologyMode::Standalone => self.render_standalone_body(window, cx),
            TopologyMode::Unknown => Label::new(i18n_topology(cx, "unknown_placeholder"))
                .text_color(muted)
                .into_any_element(),
        };

        // Cluster/Sentinel headers already include refresh; stand-alone still
        // gets a refresh so the mode can flip once CLUSTER INFO arrives.
        let header = panel_header()
            .justify_between()
            .child(h_flex().gap_2().items_center().child(Label::new(title).font_semibold()))
            .when(
                matches!(self.mode, TopologyMode::Standalone | TopologyMode::Unknown),
                |this| {
                    this.child(
                        Button::new("topo-header-refresh")
                            .outline()
                            .small()
                            .icon(Icon::new(IconName::RotateCw))
                            .tooltip(i18n_topology(cx, "refresh_tooltip"))
                            .on_click(cx.listener(|this, _, _w, cx| this.refresh(cx))),
                    )
                },
            );

        // Worded for the deployment on screen: the cluster's banner promised
        // slot coverage to a standalone user, who then looked for it (#237).
        // Held back until the mode is known, so the first frame does not
        // show one deployment's banner and the next another's.
        let banner_key = match self.mode {
            TopologyMode::Standalone => Some("topology_banner_standalone"),
            TopologyMode::Sentinel => Some("topology_banner_sentinel"),
            TopologyMode::Cluster => Some("topology_banner"),
            TopologyMode::Unknown => None,
        };
        let first_visit_hint = banner_key.filter(|_| self.show_first_visit_hint).map(|banner_key| {
            Alert::info("topology-first-visit", i18n_hints(cx, banner_key))
                .small()
                .on_close(cx.listener(|this, _, _window, cx| {
                    this.show_first_visit_hint = false;
                    update_app_state_and_save_quiet(cx, "dismiss_hint_topology", |state, _| {
                        state.dismiss_hint(HINT_TOPOLOGY)
                    });
                    cx.notify();
                }))
        });

        let show_cluster_tabs = self.mode == TopologyMode::Cluster;
        let scroll_body = v_flex()
            .id("topology-body-scroll")
            .size_full()
            .overflow_y_scrollbar()
            .p_4()
            .gap_3()
            .children(first_visit_hint)
            .child(body);

        v_flex()
            .id("topology-panel")
            .test_support()
            .size_full()
            .overflow_hidden()
            .child(
                div()
                    .id("topology-header")
                    .test_support()
                    .flex_none()
                    .w_full()
                    .child(header),
            )
            .when(show_cluster_tabs, |this| {
                this.child(
                    panel_subbar()
                        .id("topology-cluster-tabs")
                        .child(self.render_cluster_tabs(cx)),
                )
            })
            .child(
                v_flex()
                    .id("topology-body-viewport")
                    .test_support()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(scroll_body),
            )
    }
}

/// Top slots by `metric` across all masters — the client merges, re-sorts
/// and truncates (see `RedisClient::cluster_slot_stats`).
async fn fetch_slot_stats(server_id: String, db: usize, metric: SlotStatMetric) -> Result<Vec<SlotStatRow>, Error> {
    const SLOT_STATS_LIMIT: u64 = 20;
    Ok(cluster_slot_stats(&ServerDb::new(server_id, db), metric, SLOT_STATS_LIMIT).await?)
}

#[cfg(test)]
mod tests {
    use super::parse_host_port;
    use super::*;
    use crate::connection::{
        AccessMode, RedisClientDescription, TopologyEntry, TopologyMaster, set_account_read_only_on,
    };
    use crate::helpers::DEFAULT_UI_FONT_SIZE;
    use crate::test_support::{init_ui, record_events, take_events};
    use gpui::{AnyWindowHandle, Role, ScrollDelta, TestAppContext, point, px, size};
    use gpui_kit::component::Root;
    use gpui_kit::test::TestWindowExt;
    use std::collections::HashSet;

    /// Whether what `open` puts up is the destructive confirm: an alert with
    /// buttons of its own, whose Return answers Cancel (`ZedisDialog::danger`).
    fn asks_in_the_destructive_shape(
        cx: &mut TestAppContext,
        handle: AnyWindowHandle,
        topology: &Entity<ZedisTopology>,
        open: impl FnOnce(&mut ZedisTopology, &mut Window, &mut Context<ZedisTopology>),
    ) -> bool {
        cx.update_window(handle, |_, window, cx| {
            topology.update(cx, |topology, cx| open(topology, window, cx))
        })
        .expect("the window is open");
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let shaped = window.has_active_dialog(cx) && window.try_find("zedis-dialog-ok").is_some();
            window.close_all_dialogs(cx);
            shaped
        })
        .expect("the window is open")
    }

    /// Forgetting a node and resetting or removing a Sentinel's master each
    /// ask in the destructive shape: the terminal counts `CLUSTER FORGET` as
    /// destructive, and the other two make the sentinels forget what they
    /// track. Their Return used to go ahead.
    #[gpui::test]
    fn forgetting_a_node_and_resetting_or_removing_a_master_are_destructive_confirms(cx: &mut TestAppContext) {
        init_ui(cx);
        let server_state = cx.new(|_| ZedisServerState::default());
        let mut topology = None;
        let handle = cx.open_window(size(px(1000.), px(700.)), |window, cx| {
            let view = cx.new(|cx| ZedisTopology::new(server_state.clone(), window, cx));
            topology = Some(view.clone());
            Root::new(view, window, cx)
        });
        cx.run_until_parked();
        let (handle, topology): (AnyWindowHandle, _) = (handle.into(), topology.expect("the window built it"));

        assert!(
            asks_in_the_destructive_shape(cx, handle, &topology, |topology, window, cx| {
                topology.open_forget_dialog("n1".into(), "10.0.0.1:7000".into(), window, cx)
            }),
            "forget a node"
        );
        assert!(
            asks_in_the_destructive_shape(cx, handle, &topology, |topology, window, cx| {
                topology.open_sentinel_reset_dialog("mymaster".into(), window, cx)
            }),
            "reset a master"
        );
        assert!(
            asks_in_the_destructive_shape(cx, handle, &topology, |topology, window, cx| {
                topology.open_sentinel_remove_dialog("mymaster".into(), window, cx)
            }),
            "remove a master"
        );
    }

    #[test]
    fn host_port_forms_accepted_by_the_replication_forms() {
        assert_eq!(parse_host_port(" 10.0.0.4:6379 "), Some(("10.0.0.4".to_string(), 6379)));
        assert_eq!(parse_host_port("[::1]:6380"), Some(("::1".to_string(), 6380)));
        assert_eq!(
            parse_host_port("redis.internal:16379"),
            Some(("redis.internal".to_string(), 16379))
        );
        for bad in ["", "6379", ":6379", "host:", "host:0", "host:99999", "host:port"] {
            assert_eq!(parse_host_port(bad), None, "{bad}");
        }
    }

    #[gpui::test]
    fn load_card_focus_button_activates_by_keyboard_and_scales_rem(cx: &mut TestAppContext) {
        use gpui_kit::component::Theme;

        init_ui(cx);
        cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(DEFAULT_UI_FONT_SIZE)));
        let server_state = cx.new(|_| ZedisServerState::default());
        let mut topology = None;
        let handle = cx.open_window(size(px(1000.), px(700.)), |window, cx| {
            let view = cx.new(|cx| ZedisTopology::new(server_state.clone(), window, cx));
            topology = Some(view.clone());
            Root::new(view, window, cx)
        });
        let topology = topology.expect("window built topology");

        let w_14 = cx
            .update_window(handle.into(), |_, window, cx| {
                topology.update(cx, |this, cx| {
                    this.mode = TopologyMode::Cluster;
                    this.cluster_tab = ClusterTab::Load;
                    this.node_loads = vec![ClusterNodeLoad {
                        node_id: "node-alpha-1111".into(),
                        addr: "10.0.0.1:7000".into(),
                        slot_count: 5461,
                        color_index: 0,
                        used_memory: 2_097_152,
                        ops_per_sec: 1200,
                        connected_clients: 12,
                        keys: 500,
                    }];
                    cx.notify();
                });
                window.render_frame(cx);

                let card = window.find("load-card-node-alpha-1111");
                assert!(card.visible());
                assert_eq!(card.label(), Some("10.0.0.1:7000"));
                card.bounds().size.width
            })
            .expect("window is open");

        cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(20.)));
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let w_20 = window.find("load-card-node-alpha-1111").bounds().size.width;
            assert!(w_20 > w_14, "load card should scale with rem ({w_14:?} -> {w_20:?})");

            for _ in 0..32 {
                if window.find("load-card-node-alpha-1111").focused() == Some(true) {
                    break;
                }
                window.press("tab", cx);
            }
            assert_eq!(window.find("load-card-node-alpha-1111").focused(), Some(true));
            window.press("enter", cx);
            window.render_frame(cx);
            assert_eq!(topology.read(cx).cluster_tab, ClusterTab::Reshard);
            assert_eq!(
                topology.read(cx).reshard_source_input.read(cx).value(),
                "node-alpha-1111"
            );
        })
        .expect("window is open");
    }

    #[gpui::test]
    fn sentinel_mode_renders_quorum_in_readonly_and_admin_controls_when_writable(cx: &mut TestAppContext) {
        struct ResetReadOnlyOnDrop;
        impl Drop for ResetReadOnlyOnDrop {
            fn drop(&mut self) {
                set_account_read_only_on(Default::default());
            }
        }
        let _reset = ResetReadOnlyOnDrop;
        set_account_read_only_on(Default::default());

        init_ui(cx);
        let server_state = cx.new(|_| {
            let mut state = ZedisServerState::new_for_test("snt-topo-readonly-test");
            state.set_topology_for_test(
                (1, 2),
                RedisClientDescription {
                    server_type: "Sentinel".into(),
                    topology: vec![TopologyMaster {
                        master: TopologyEntry {
                            addr: "10.0.0.1:6379".into(),
                            role_marker: "●".into(),
                            annotation: "(mymaster)".into(),
                            master_name: "mymaster".into(),
                            ..Default::default()
                        },
                        replicas: vec![TopologyEntry {
                            addr: "10.0.0.2:6380".into(),
                            role_marker: "↳".into(),
                            ..Default::default()
                        }],
                    }],
                    sentinel_master_names: vec!["mymaster".into(), "secondary".into()],
                    ..Default::default()
                },
            );
            state.set_sentinel_masters_for_test(vec![SentinelMaster {
                name: "mymaster".into(),
                ip: "10.0.0.1".into(),
                port: 6379,
                flags: "master".into(),
                quorum: 2,
                num_replicas: 1,
                num_other_sentinels: 2,
                down_after_ms: 5000,
                failover_timeout_ms: 180000,
                parallel_syncs: 1,
            }]);
            state.set_access_mode_for_test(AccessMode::StrictReadOnly);
            state
        });

        let mut topology = None;
        let handle = cx.open_window(size(px(1000.), px(700.)), |window, cx| {
            let view = cx.new(|cx| {
                let mut view = ZedisTopology::new(server_state.clone(), window, cx);
                // Prevent background network dial during synthetic UI assertion.
                view.sentinel_info_requested = true;
                view
            });
            topology = Some(view.clone());
            Root::new(view, window, cx)
        });
        cx.run_until_parked();
        let topology = topology.expect("topology view");
        let readonly_banner_text = cx.update(|cx| i18n_topology(cx, "readonly_banner").to_string());

        // Read-only account / ACL user: CKQUORUM, switcher, chips, replica row, and read-only banner render;
        // admin buttons stay hidden.
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("topo-snt-ckquorum-mymaster").visible());
            assert!(window.find("topo-snt-switch-mymaster").visible());
            assert!(window.find("topo-snt-switch-secondary").visible());
            assert!(
                window
                    .within("topo-snt-rrow-10.0.0.2:6380")
                    .find_all_by_role(Role::Label)
                    .iter()
                    .any(|l| l.value() == Some("10.0.0.2:6380"))
            );
            assert!(
                window
                    .within("topo-snt-chips-mymaster")
                    .find_all_by_role(Role::Label)
                    .iter()
                    .any(|l| l.value().is_some_and(|v| v.contains('2')))
            );
            let banner = window.find("topo-snt-readonly-banner");
            assert!(banner.visible());
            assert_eq!(banner.value(), Some(readonly_banner_text.as_str()));
            assert!(window.try_find("topo-snt-failover-mymaster").is_none());
            assert!(window.try_find("topo-snt-settings-mymaster").is_none());
            assert!(window.try_find("topo-snt-add-master").is_none());
        })
        .expect("window open");

        // Bridge read-only account / `:ro` server rule: `PUT /v1/servers/{id}` would 403,
        // so the master switcher is hidden and `switch_sentinel_master` refuses with a warning,
        // while read-only `CKQUORUM` remains available.
        let event_log = record_events(cx, &server_state);
        set_account_read_only_on(HashSet::from(["snt-topo-readonly-test".to_string()]));
        cx.update(|cx| {
            topology.update(cx, |_, cx| cx.notify());
        });
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("topo-snt-ckquorum-mymaster").visible());
            assert!(window.try_find("topo-snt-switch-mymaster").is_none());
            assert!(window.try_find("topo-snt-switch-secondary").is_none());
        })
        .expect("window open");
        server_state.update(cx, |s, cx| s.switch_sentinel_master("secondary".into(), cx));
        let readonly_ops_notice = cx.update(|cx| i18n_topology(cx, "sentinel_ops_readonly"));
        let events = take_events(&event_log);
        assert!(
            events
                .iter()
                .any(|e| e == &format!("notice Warning: {readonly_ops_notice}")),
            "expected readonly warning in {events:?}"
        );
        set_account_read_only_on(Default::default());

        // Writable connection: admin buttons and switcher appear, and read-only banner disappears.
        cx.update(|cx| {
            server_state.update(cx, |s, _| {
                s.set_access_mode_for_test(AccessMode::ReadWrite);
            });
            topology.update(cx, |_, cx| cx.notify());
        });
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("topo-snt-readonly-banner").is_none());
            assert!(window.find("topo-snt-switch-mymaster").visible());
            assert!(window.find("topo-snt-switch-secondary").visible());
            assert!(window.find("topo-snt-failover-mymaster").visible());
            assert!(window.find("topo-snt-settings-mymaster").visible());
            assert!(window.find("topo-snt-reset-mymaster").visible());
            assert!(window.find("topo-snt-remove-mymaster").visible());
            assert!(window.find("topo-snt-add-master").visible());
            assert!(window.find("topo-snt-flushconfig").visible());
        })
        .expect("window open");
    }

    fn build_cluster_topology(
        cx: &mut TestAppContext,
        master_count: usize,
    ) -> (AnyWindowHandle, Entity<ZedisTopology>) {
        use crate::connection::{ClusterMasterSlotSummary, ClusterSlotRange};
        let masters: Vec<TopologyMaster> = (0..master_count)
            .map(|i| TopologyMaster {
                master: TopologyEntry {
                    node_id: format!("node-master-{i:04}-abcdef0123456789"),
                    addr: format!("10.0.1.{}:7000", i + 1),
                    role_marker: "●".into(),
                    annotation: format!("{}-{}", i * 100, i * 100 + 99),
                    ..Default::default()
                },
                replicas: vec![TopologyEntry {
                    node_id: format!("node-repl-{i:04}-abcdef0123456789"),
                    addr: format!("10.0.2.{}:7001", i + 1),
                    role_marker: "↳".into(),
                    ..Default::default()
                }],
            })
            .collect();
        let owners = masters
            .iter()
            .enumerate()
            .map(|(i, m)| ClusterSlotRange {
                start: i as u16 * 100,
                end: i as u16 * 100 + 99,
                node_id: m.master.node_id.to_string(),
                addr: m.master.addr.to_string(),
                color_index: i,
            })
            .collect();
        let slot_map = ClusterSlotMap {
            owners,
            masters: masters
                .iter()
                .enumerate()
                .map(|(i, m)| ClusterMasterSlotSummary {
                    node_id: m.master.node_id.to_string(),
                    addr: m.master.addr.to_string(),
                    color_index: i,
                    slot_count: 100,
                })
                .collect(),
            assigned_slots: (master_count * 100).min(16384) as u32,
            ..Default::default()
        };
        let server_state = cx.new(|_| {
            let mut state = ZedisServerState::new_for_test("cluster-topo-scroll-test");
            state.set_topology_for_test(
                (master_count, master_count * 2),
                RedisClientDescription {
                    server_type: "Cluster".into(),
                    topology: masters,
                    slot_map,
                    ..Default::default()
                },
            );
            state
        });
        let mut topology = None;
        let handle = cx.open_window(size(px(960.), px(600.)), |window, cx| {
            let view = cx.new(|cx| ZedisTopology::new(server_state.clone(), window, cx));
            topology = Some(view.clone());
            Root::new(view, window, cx)
        });
        cx.run_until_parked();
        (handle.into(), topology.expect("topology built"))
    }

    #[gpui::test]
    fn cluster_topology_pins_header_and_tabs_while_body_scrolls_at_600px(cx: &mut TestAppContext) {
        init_ui(cx);
        let (handle, topology) = build_cluster_topology(cx, 60);

        // Nodes tab overflows 600px viewport: header + cluster sub-tabs stay pinned while body scrolls.
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let header_bounds = window.find("topology-header").bounds();
            let refresh_bounds = window.find("topo-refresh").bounds();
            let scroll_bounds = window.find("topology-body-viewport").bounds();
            let last_forget_y_before = window
                .find("topo-forget-node-repl-0059-abcdef0123456789")
                .bounds()
                .origin
                .y;

            assert!(header_bounds.bottom() <= refresh_bounds.origin.y + px(12.));
            assert!(refresh_bounds.bottom() <= scroll_bounds.origin.y + px(12.));
            assert!(scroll_bounds.bottom() <= px(601.));
            assert!(
                last_forget_y_before > scroll_bounds.bottom(),
                "60 masters + replicas should overflow 600px scroll viewport"
            );

            window.scroll(
                "topology-body-viewport",
                ScrollDelta::Pixels(point(px(0.), px(-280.))),
                cx,
            );
            window.render_frame(cx);

            assert_eq!(window.find("topology-header").bounds().origin.y, header_bounds.origin.y);
            assert_eq!(window.find("topo-refresh").bounds().origin.y, refresh_bounds.origin.y);
            let last_forget_y_after = window
                .find("topo-forget-node-repl-0059-abcdef0123456789")
                .bounds()
                .origin
                .y;
            assert!(
                last_forget_y_after < last_forget_y_before,
                "nodes body should scroll upward ({last_forget_y_before:?} -> {last_forget_y_after:?})"
            );
        })
        .expect("window open");

        // Slots tab with assigned ranges + unassigned gaps also keeps header/tabs pinned and scrolls cleanly.
        cx.update(|cx| {
            topology.update(cx, |this, cx| this.set_cluster_tab(ClusterTab::Slots, cx));
        });
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let header_y = window.find("topology-header").bounds().origin.y;
            let tabs_y = window.find("topo-refresh").bounds().origin.y;
            let scroll_bounds = window.find("topology-body-viewport").bounds();
            let addslots_y_before = window.find("topo-addslots").bounds().origin.y;
            assert!(scroll_bounds.bottom() <= px(601.));

            window.scroll(
                "topology-body-viewport",
                ScrollDelta::Pixels(point(px(0.), px(-220.))),
                cx,
            );
            window.render_frame(cx);

            assert_eq!(window.find("topology-header").bounds().origin.y, header_y);
            assert_eq!(window.find("topo-refresh").bounds().origin.y, tabs_y);
            assert!(window.find("topo-addslots").bounds().origin.y < addslots_y_before);
        })
        .expect("window open");

        // Reshard tab with many masters also keeps header/tabs pinned and scrolls cleanly at 600px.
        cx.update(|cx| {
            topology.update(cx, |this, cx| this.set_cluster_tab(ClusterTab::Reshard, cx));
        });
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let header_y = window.find("topology-header").bounds().origin.y;
            let tabs_y = window.find("topo-refresh").bounds().origin.y;
            let scroll_bounds = window.find("topology-body-viewport").bounds();
            let rebalance_y_before = window.find("topo-rebalance-plan").bounds().origin.y;
            assert!(scroll_bounds.bottom() <= px(601.));

            window.scroll(
                "topology-body-viewport",
                ScrollDelta::Pixels(point(px(0.), px(-220.))),
                cx,
            );
            window.render_frame(cx);

            assert_eq!(window.find("topology-header").bounds().origin.y, header_y);
            assert_eq!(window.find("topo-refresh").bounds().origin.y, tabs_y);
            assert!(window.find("topo-rebalance-plan").bounds().origin.y < rebalance_y_before);
        })
        .expect("window open");
    }
}
