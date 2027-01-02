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

use super::*;
#[cfg(not(target_family = "wasm"))]
use crate::helpers::set_configured_proxy;
use crate::states::get_active_alerts_snapshot;
use crate::test_support::init_ui;
#[cfg(not(target_family = "wasm"))]
use crate::test_support::{hold_the_alert_snapshot, hold_the_proxy};
use alerts_dialog::{
    ALERTS_MASTER_CHECKBOX_ID, ALERTS_RESET_BTN_ID, ALERTS_WEBHOOK_ERROR_ID, ALERTS_WEBHOOK_INPUT_ID,
    ZedisServerAlertsDialog,
};
use gpui::{AppContext, TestAppContext, size};
use gpui_kit::component::Root;
use gpui_kit::test::TestWindowExt;
use overview::{memory_axis, net_rate_label};
use zedis_core::alerts::{AlertComparator, AlertMetric, AlertRule, AlertSample};
use zedis_db::get_alert_rules_manager;

#[test]
fn a_rate_the_server_does_not_measure_is_not_shown_as_minus_one() {
    assert_eq!(net_rate_label(1.25, 30.), "1.2 / 30.0 KB/s");
    assert_eq!(net_rate_label(0., 0.), "0.0 / 0.0 KB/s");
    // Dragonfly's `instantaneous_*_kbps:-1`.
    assert_eq!(net_rate_label(-1., -1.), "--");
}

/// The x labels are as many as the chart has room for — a fixed ten ran
/// into each other — and the two at the right edge never touch, the
/// last one being right-aligned (#200).
#[test]
fn x_labels_are_thinned_to_what_the_chart_is_wide_enough_for() {
    // Two columns in a 1280px window with the sidebar open.
    let width = chart_plot_width(1100., 2);
    assert!((440.0..460.0).contains(&width), "{width}");
    // "22:13:20" at the axis' 10px, about 48px: five labels fit, so 60
    // samples are labelled every twelfth.
    assert_eq!(tick_margin_for(60, 48., width), 12);
    // Wider labels: fewer of them. One column: more.
    assert!(tick_margin_for(60, 60., width) > 12);
    assert!(tick_margin_for(60, 48., chart_plot_width(1100., 1)) < 12);
    // Whatever the room, two labelled samples are far enough apart for
    // a centred label beside a right-aligned one.
    for (samples, label, width) in [(60, 48., width), (1800, 48., 900.), (61, 70., 300.)] {
        let margin = tick_margin_for(samples, label, width);
        let spacing = margin as f32 * width / samples as f32;
        assert!(
            spacing >= label * 1.5,
            "{samples} samples, {label}px labels in {width}px"
        );
    }
    // Never zero — the chart would label nothing — however few samples
    // or little room there is.
    assert_eq!(tick_margin_for(3, 48., width), 1);
    assert_eq!(tick_margin_for(0, 0., 0.), 1);
    assert_eq!(tick_margin_for(60, 48., 0.), 60);
}

#[test]
fn the_memory_axis_frames_the_samples_instead_of_starting_at_zero() {
    // Steady: a band around the value, the line in its middle.
    let (low, high) = memory_axis(508.0, 508.0);
    assert!(
        low > 490.0 && low < 508.0 && high > 508.0 && high < 526.0,
        "{low}..{high}"
    );
    // Moving: the range plus a quarter of it either side.
    assert_eq!(memory_axis(100.0, 500.0), (0.0, 600.0));
    assert_eq!(memory_axis(400.0, 500.0), (375.0, 525.0));
    // Small numbers never go below zero; no samples is still an axis.
    assert_eq!(memory_axis(0.5, 0.5).0, 0.0);
    assert_eq!(memory_axis(f64::MAX, f64::MIN), (0.0, 1.0));
}

#[test]
fn the_csv_has_one_row_per_sample_with_the_raw_numbers() {
    let samples = vec![
        RedisMetrics {
            timestamp_ms: 1_700_000_000_000,
            used_memory: 1024,
            mem_fragmentation_ratio: 1.25,
            blocked_clients: 2,
            ..Default::default()
        },
        RedisMetrics {
            timestamp_ms: 1_700_000_060_000,
            used_memory: 2048,
            ..Default::default()
        },
    ];
    let csv = metrics_csv(&samples);
    let lines: Vec<&str> = csv.lines().collect();
    assert_eq!(lines.len(), 3);
    assert!(lines[0].starts_with("time,timestamp_ms,latency_ms,connected_clients,blocked_clients"));
    assert!(lines[1].contains(",1700000000000,0,0,2,0,1024,0,1.25,"), "{}", lines[1]);
    assert!(lines[2].contains(",1700000060000,0,0,0,0,2048,0,0,"), "{}", lines[2]);
}

#[gpui::test]
fn alerts_are_off_by_default_and_can_be_opted_in_from_the_dialog(cx: &mut TestAppContext) {
    init_ui(cx);
    let server_id = "metrics-alert-test-srv";
    assert!(
        !get_alert_rules_manager().is_enabled(server_id, None),
        "alerts must be off by default"
    );
    let server_state = cx.new(|_| ZedisServerState::new_for_test(server_id));
    let mut dialog_entity = None;
    let handle = cx.open_window(size(px(800.), px(700.)), |window, cx| {
        let view = cx.new(|cx| ZedisServerAlertsDialog::new(server_state.clone(), window, cx));
        dialog_entity = Some(view.clone());
        Root::new(view, window, cx)
    });
    let dialog_entity = dialog_entity.expect("dialog view created");

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(ALERTS_MASTER_CHECKBOX_ID).is_some());
        assert!(window.try_find(ALERTS_RESET_BTN_ID).is_some());
        let (enabled, rules) = dialog_entity.read(cx).collect_config(cx);
        assert!(!enabled, "dialog starts unchecked when server has not opted in");
        assert!(!rules.is_empty());

        window.click(ALERTS_MASTER_CHECKBOX_ID, cx);
    })
    .expect("window open");
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        let (enabled, rules) = dialog_entity.read(cx).collect_config(cx);
        assert!(enabled, "clicking master checkbox opts in");
        get_alert_rules_manager()
            .save_config(server_id, enabled, rules)
            .expect("save alert config");
        assert!(get_alert_rules_manager().is_enabled(server_id, None));
    })
    .expect("window open");
}

#[gpui::test]
fn switching_metrics_tabs_manages_child_panel_lifecycles(cx: &mut TestAppContext) {
    init_ui(cx);
    let server_state = cx.new(|_| ZedisServerState::new_for_test("metrics-tab-test-srv"));
    let mut metrics_entity = None;
    let handle = cx.open_window(size(px(960.), px(700.)), |window, cx| {
        let view = cx.new(|cx| ZedisMetrics::new(server_state.clone(), window, cx));
        metrics_entity = Some(view.clone());
        Root::new(view, window, cx)
    });
    let metrics_entity = metrics_entity.expect("metrics view created");

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(metrics_entity.read(cx).active_tab, MetricsTab::Overview);
        assert!(metrics_entity.read(cx).command_stats.is_none());
        assert!(metrics_entity.read(cx).raw_info.is_none());

        window.click(METRICS_TAB_COMMAND_STATS_ID, cx);
    })
    .expect("window open");
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(metrics_entity.read(cx).active_tab, MetricsTab::CommandStats);
        assert!(metrics_entity.read(cx).command_stats.is_some());
        assert!(metrics_entity.read(cx).raw_info.is_none());

        window.click(METRICS_TAB_RAW_INFO_ID, cx);
    })
    .expect("window open");
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(metrics_entity.read(cx).active_tab, MetricsTab::RawInfo);
        assert!(
            metrics_entity.read(cx).command_stats.is_none(),
            "leaving CommandStats drops its PanelPoll"
        );
        assert!(metrics_entity.read(cx).raw_info.is_some());

        window.click(METRICS_TAB_OVERVIEW_ID, cx);
    })
    .expect("window open");
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(metrics_entity.read(cx).active_tab, MetricsTab::Overview);
        assert!(metrics_entity.read(cx).command_stats.is_none());
        assert!(metrics_entity.read(cx).raw_info.is_none());
    })
    .expect("window open");
}

#[gpui::test]
fn idle_ticks_skip_redundant_rebuilds_and_notify_only_on_new_samples(cx: &mut TestAppContext) {
    init_ui(cx);
    let server_id = "metrics-idle-test";
    let cache = get_metrics_cache();
    cache.remove_server(server_id);
    cache.add_metrics(
        server_id,
        RedisMetrics {
            timestamp_ms: 1_700_000_000_000,
            used_memory: 1024,
            ..Default::default()
        },
    );

    let server_state = cx.new(|_| ZedisServerState::new_for_test(server_id));
    let mut metrics_view = None;
    let handle = cx.open_window(size(px(960.), px(700.)), |window, cx| {
        let view = cx.new(|cx| ZedisMetrics::new(server_state.clone(), window, cx));
        metrics_view = Some(view.clone());
        Root::new(view, window, cx)
    });
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
        .expect("window open");
    let metrics = metrics_view.expect("metrics view created");

    let notify_count = std::rc::Rc::new(std::cell::Cell::new(0usize));
    let counter = notify_count.clone();
    let _sub = cx.update(|cx| {
        cx.observe(&metrics, move |_, _| {
            counter.set(counter.get() + 1);
        })
    });

    metrics.update(cx, |m, cx| {
        m.tick(cx);
        m.tick(cx);
        m.tick(cx);
    });
    assert_eq!(
        notify_count.get(),
        0,
        "idle ticks with unchanged latest timestamp should not re-notify"
    );

    cache.add_metrics(
        server_id,
        RedisMetrics {
            timestamp_ms: 1_700_000_002_000,
            used_memory: 2048,
            ..Default::default()
        },
    );
    metrics.update(cx, |m, cx| m.tick(cx));
    assert_eq!(notify_count.get(), 1, "new sample timestamp should trigger one update");
    assert_eq!(
        metrics.read_with(cx, |m, _| m.latest_metrics.map(|s| s.used_memory)),
        Some(2048)
    );

    cache.remove_server(server_id);
}

#[gpui::test]
fn overview_kpi_tiles_and_multi_series_legends_render_without_back_button(cx: &mut TestAppContext) {
    use crate::helpers::DEFAULT_UI_FONT_SIZE;
    use gpui::Role;
    use gpui_kit::component::Theme;

    init_ui(cx);
    cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(DEFAULT_UI_FONT_SIZE)));
    let server_id = "metrics-overview-kpi-test";
    let cache = get_metrics_cache();
    cache.remove_server(server_id);
    for (idx, ts) in [1_700_000_000_000_i64, 1_700_000_002_000_i64].into_iter().enumerate() {
        cache.add_metrics(
            server_id,
            RedisMetrics {
                timestamp_ms: ts,
                used_memory: 1024 * 1024 * (10 + idx as u64),
                connected_clients: 4 + idx as u64,
                latency_ms: 2 + idx as u64,
                used_cpu_sys: 1.5 + idx as f64,
                used_cpu_user: 2.5 + idx as f64,
                mem_fragmentation_ratio: 1.05,
                ..Default::default()
            },
        );
    }

    let server_state = cx.new(|_| ZedisServerState::new_for_test(server_id));
    let handle = cx.open_window(size(px(1100.), px(760.)), |window, cx| {
        let view = cx.new(|cx| ZedisMetrics::new(server_state.clone(), window, cx));
        Root::new(view, window, cx)
    });
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("metrics-back").is_none());
        for key in [
            "memory",
            "clients",
            "ops",
            "latency",
            "hit-rate",
            "net",
            "fragmentation",
            "evicted",
        ] {
            assert!(
                window.find(format!("metrics-stat-card-{key}")).visible(),
                "missing compact KPI tile {key}"
            );
        }
        let sys_labels: Vec<String> = window
            .within("metrics-cpu-legend-0")
            .find_all_by_role(Role::Label)
            .into_iter()
            .filter_map(|l| l.value().map(str::to_string))
            .collect();
        let user_labels: Vec<String> = window
            .within("metrics-cpu-legend-1")
            .find_all_by_role(Role::Label)
            .into_iter()
            .filter_map(|l| l.value().map(str::to_string))
            .collect();
        assert_eq!(sys_labels, vec!["System"]);
        assert_eq!(user_labels, vec!["User"]);
    })
    .expect("metrics overview window open");

    cache.remove_server(server_id);
}

#[gpui::test]
fn overview_scroll_container_exposes_overflow_and_scrollbar(cx: &mut TestAppContext) {
    init_ui(cx);
    let server_id = "metrics-overview-scroll-test";
    let cache = get_metrics_cache();
    cache.remove_server(server_id);
    for (idx, ts) in [1_700_000_000_000_i64, 1_700_000_002_000_i64].into_iter().enumerate() {
        cache.add_metrics(
            server_id,
            RedisMetrics {
                timestamp_ms: ts,
                used_memory: 1024 * 1024 * (10 + idx as u64),
                connected_clients: 4 + idx as u64,
                latency_ms: 2 + idx as u64,
                used_cpu_sys: 1.5 + idx as f64,
                used_cpu_user: 2.5 + idx as f64,
                mem_fragmentation_ratio: 1.05,
                ..Default::default()
            },
        );
    }

    let server_state = cx.new(|_| ZedisServerState::new_for_test(server_id));
    let mut metrics_view = None;
    let handle = cx.open_window(size(px(960.), px(520.)), |window, cx| {
        let view = cx.new(|cx| ZedisMetrics::new(server_state.clone(), window, cx));
        metrics_view = Some(view.clone());
        Root::new(view, window, cx)
    });
    let metrics = metrics_view.expect("metrics view created");
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        let viewport_bounds = window.find("metrics-overview-viewport").bounds();
        let scroll_bounds = window.find("metrics-overview-scroll").bounds();
        assert!(
            scroll_bounds.size.height <= px(520.) && scroll_bounds.size.height <= viewport_bounds.size.height,
            "scroll viewport must stay constrained inside overview height: {scroll_bounds:?} vs {viewport_bounds:?}"
        );
        assert!(
            metrics.read(cx).overview_scroll.max_offset().y > px(0.),
            "overview charts must overflow vertically so the scrollbar can scroll"
        );
        assert!(window.find("metrics-overview-scrollbar").visible());
    })
    .expect("metrics scroll window open");

    cache.remove_server(server_id);
}

#[gpui::test]
fn alerts_dialog_validates_and_persists_webhook_url(cx: &mut TestAppContext) {
    init_ui(cx);
    let server_id = "metrics-alert-webhook-dialog-srv";
    let _ = get_alert_rules_manager().save_rules(server_id, false, vec![], None);

    let server_state = cx.new(|_| ZedisServerState::new_for_test(server_id));
    let mut metrics_view = None;
    let handle = cx.open_window(size(px(960.), px(760.)), |window, cx| {
        let view = cx.new(|cx| ZedisMetrics::new(server_state.clone(), window, cx));
        metrics_view = Some(view.clone());
        Root::new(view, window, cx)
    });
    let _metrics = metrics_view.expect("metrics view created");

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        open_server_alerts_dialog(server_state.clone(), window, cx);
    })
    .expect("window open");
    cx.run_until_parked();

    // Enter a blocked cloud metadata URL and click Save -> stays open with inline error.
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(ALERTS_WEBHOOK_INPUT_ID).is_some());
        assert!(window.try_find(ALERTS_WEBHOOK_ERROR_ID).is_none());
        window.click(ALERTS_WEBHOOK_INPUT_ID, cx);
        window.render_frame(cx);
        window.input("http://169.254.169.254/latest", cx);
        window.click("zedis-dialog-ok", cx);
    })
    .expect("window open");
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find(ALERTS_WEBHOOK_ERROR_ID).is_some(),
            "invalid webhook URL shows inline error"
        );
        assert!(
            window.try_find(ALERTS_WEBHOOK_INPUT_ID).is_some(),
            "dialog remains open on validation failure"
        );
        assert_eq!(get_alert_rules_manager().webhook_url_for(server_id), None);

        // Select all and clear the invalid URL cleanly, then type valid URL.
        window.click(ALERTS_WEBHOOK_INPUT_ID, cx);
        window.press("secondary-a", cx);
        window.press("backspace", cx);
    })
    .expect("window open");
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find(ALERTS_WEBHOOK_INPUT_ID).value(), Some(""));
        window.input("https://hooks.example.com/alerts", cx);
        window.click(ALERTS_MASTER_CHECKBOX_ID, cx);
    })
    .expect("window open");
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find(ALERTS_WEBHOOK_ERROR_ID).is_none(),
            "editing webhook clears inline error"
        );
        window.click("zedis-dialog-ok", cx);
    })
    .expect("window open");
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find(ALERTS_WEBHOOK_INPUT_ID).is_none(),
            "valid webhook closes the dialog"
        );
        assert!(get_alert_rules_manager().is_enabled(server_id, None));
        assert_eq!(
            get_alert_rules_manager().webhook_url_for(server_id).as_deref(),
            Some("https://hooks.example.com/alerts")
        );
        // Re-open dialog and verify prefilled webhook URL.
        open_server_alerts_dialog(server_state.clone(), window, cx);
    })
    .expect("window open");
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find(ALERTS_WEBHOOK_INPUT_ID).value(),
            Some("https://hooks.example.com/alerts")
        );
    })
    .expect("window open");
}

#[cfg(not(target_family = "wasm"))]
#[gpui::test]
fn evaluated_alerts_update_snapshot_and_dispatch_webhook(cx: &mut TestAppContext) {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let _proxy_guard = hold_the_proxy();
    let _alert_guard = hold_the_alert_snapshot();
    set_configured_proxy("none");
    init_ui(cx);
    get_active_alerts_snapshot().clear();

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind webhook listener");
    let addr = listener.local_addr().expect("listener addr");
    let server_thread = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept webhook");
        let mut raw = Vec::new();
        let mut buf = [0u8; 1024];
        let header_end = loop {
            let n = stream.read(&mut buf).expect("read webhook");
            assert!(n > 0, "unexpected EOF before HTTP headers");
            raw.extend_from_slice(&buf[..n]);
            if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
        };
        let headers = String::from_utf8_lossy(&raw[..header_end]);
        let content_length = headers
            .lines()
            .find_map(|line| {
                let (name, val) = line.split_once(':')?;
                name.trim()
                    .eq_ignore_ascii_case("content-length")
                    .then(|| val.trim().parse::<usize>().ok())
                    .flatten()
            })
            .unwrap_or(0);
        while raw.len() < header_end + content_length {
            let n = stream.read(&mut buf).expect("read webhook body");
            if n == 0 {
                break;
            }
            raw.extend_from_slice(&buf[..n]);
        }
        let req = String::from_utf8_lossy(&raw).to_string();
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
            .expect("write webhook ack");
        req
    });

    let server_id = "metrics-alert-dispatch-srv";
    let rule = AlertRule {
        metric: AlertMetric::MemoryPercent,
        enabled: true,
        comparator: AlertComparator::Above,
        threshold: 80.0,
        sustained_secs: 0,
        cooldown_secs: 60,
    };
    get_alert_rules_manager()
        .save_rules(server_id, true, vec![rule], Some(format!("http://{addr}/hook")))
        .expect("save alert rules");

    let server_state = cx.new(|_| ZedisServerState::new_for_test(server_id));
    server_state.update(cx, |state, cx| {
        state.evaluate_alert_sample_for_test(
            AlertSample {
                timestamp_ms: 10_000,
                used_memory: 900,
                maxmemory: 1_000,
                ..Default::default()
            },
            cx,
        );
        assert_eq!(state.active_alerts().len(), 1);
        assert_eq!(get_active_alerts_snapshot().count_for(server_id), 1);
    });
    cx.run_until_parked();

    let raw_req = server_thread.join().expect("webhook server thread");
    assert!(raw_req.starts_with("POST /hook HTTP/"), "{raw_req}");
    assert!(
        raw_req.to_ascii_lowercase().contains("content-type: application/json"),
        "{raw_req}"
    );
    let body = raw_req.split("\r\n\r\n").nth(1).unwrap_or("");
    let json: serde_json::Value = serde_json::from_str(body).expect("webhook json");
    assert_eq!(json["event"], "zedis.alert.triggered");
    assert_eq!(json["server_id"], server_id);
    assert_eq!(json["metric"], "memory_percent");
    assert_eq!(json["observed_value"], 90.0);

    // Recovery clears the shared active alert snapshot.
    server_state.update(cx, |state, cx| {
        state.evaluate_alert_sample_for_test(
            AlertSample {
                timestamp_ms: 20_000,
                used_memory: 400,
                maxmemory: 1_000,
                ..Default::default()
            },
            cx,
        );
        assert!(state.active_alerts().is_empty());
        assert_eq!(get_active_alerts_snapshot().count_for(server_id), 0);
    });

    // Re-breach after cooldown -> disabling alerts clears the snapshot.
    server_state.update(cx, |state, cx| {
        state.evaluate_alert_sample_for_test(
            AlertSample {
                timestamp_ms: 90_000,
                used_memory: 950,
                maxmemory: 1_000,
                ..Default::default()
            },
            cx,
        );
        assert_eq!(get_active_alerts_snapshot().count_for(server_id), 1);
        state.notify_alert_config_changed(false, cx);
        assert_eq!(get_active_alerts_snapshot().count_for(server_id), 0);
    });

    // Re-enable and trigger again -> disconnect clears the snapshot cleanly.
    server_state.update(cx, |state, cx| {
        state.evaluate_alert_sample_for_test(
            AlertSample {
                timestamp_ms: 160_000,
                used_memory: 950,
                maxmemory: 1_000,
                ..Default::default()
            },
            cx,
        );
        assert_eq!(get_active_alerts_snapshot().count_for(server_id), 1);
        state.disconnect(cx);
        assert_eq!(get_active_alerts_snapshot().count_for(server_id), 0);
    });

    set_configured_proxy("");
    get_active_alerts_snapshot().clear();
}

#[gpui::test]
fn kpi_stat_cards_navigate_to_target_panels_and_command_stats_tab(cx: &mut TestAppContext) {
    init_ui(cx);
    cx.update_global::<ZedisGlobalStore, _>(|store, cx| {
        store.update(cx, |state, cx| {
            state.go_to(
                Route::Server {
                    id: "s1".into(),
                    db: 0,
                    view: ServerView::Metrics,
                },
                cx,
            );
        });
    });

    let server_state = cx.new(|_| ZedisServerState::default());
    let mut view_slot = None;
    let handle = cx.open_window(size(px(1100.), px(800.)), |window, cx| {
        let view = cx.new(|cx| ZedisMetrics::new(server_state.clone(), window, cx));
        view.update(cx, |this, cx| {
            this.latest_metrics = Some(RedisMetrics {
                used_memory: 4096,
                connected_clients: 5,
                blocked_clients: 1,
                instantaneous_ops_per_sec: 120,
                latency_ms: 8,
                ..Default::default()
            });
            cx.notify();
        });
        view_slot = Some(view.clone());
        Root::new(view, window, cx)
    });
    let view = view_slot.expect("metrics view");
    let any: gpui::AnyWindowHandle = handle.into();
    cx.run_until_parked();

    for (card_id, expected_view) in [
        ("metrics-stat-card-memory", ServerView::MemoryAnalysis),
        ("metrics-stat-card-clients", ServerView::Clients),
        ("metrics-stat-card-latency", ServerView::Slowlog),
    ] {
        cx.update_global::<ZedisGlobalStore, _>(|store, cx| {
            store.update(cx, |state, cx| state.go_to_view(ServerView::Metrics, cx));
        });
        cx.update_window(any, |_, window, cx| {
            window.render_frame(cx);
            window.click(card_id, cx);
        })
        .expect("click KPI stat card");
        cx.run_until_parked();
        cx.read_global::<ZedisGlobalStore, _>(|store, cx| {
            assert_eq!(store.read(cx).route().server_view(), Some(expected_view));
        });
    }

    // Ops card switches to the CommandStats tab within Metrics.
    cx.update_window(any, |_, window, cx| {
        window.render_frame(cx);
        window.click("metrics-stat-card-ops", cx);
    })
    .expect("click ops KPI stat card");
    cx.run_until_parked();
    view.read_with(cx, |this, _| {
        assert_eq!(this.active_tab, MetricsTab::CommandStats);
    });
}
