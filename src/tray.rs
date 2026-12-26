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

use crate::connection::{RedisServer, get_servers};
use crate::helpers::{channel, pacing};
use crate::states::{
    GlobalEvent, RedisMetrics, Route, ZedisAppState, ZedisGlobalStore, get_active_alerts_snapshot, get_metrics_cache,
    i18n_tray, pick_primary_alerting_server,
};
use crate::views::open_settings_window;
use gpui::{App, BorrowAppContext, Context, Subscription};
use image::RgbaImage;
#[cfg(target_os = "macos")]
use image::imageops::{self, FilterType};
use rust_i18n::t;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use tracing::error;
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{Icon, TrayIconBuilder};

const MENU_ID_QUIT: &str = "quit";
const MENU_ID_SHOW: &str = "show";
const MENU_ID_ALERTS: &str = "alerts";
const MENU_ID_NEW_CONNECTION: &str = "new_connection";
const MENU_ID_PREFERENCES: &str = "preferences";
const MENU_ID_SERVER_PREFIX: &str = "server:";

/// The height `tray-icon` gives a status item's image on macOS, in points: a
/// taller bitmap is scaled down to exactly this (22 since tray-icon 0.26; it
/// was 18 before), and it is the whole height a menu bar item has.
#[cfg(target_os = "macos")]
const MENU_BAR_SLOT_PT: u32 = 22;
/// The height the artwork is drawn at inside that slot, the rest being
/// transparent margin. The app icon is a tile drawn to the edges of its
/// canvas, so handed over as it is the tile stood the full 22pt and touched
/// the bar top and bottom. At 16, where the glyphs beside it sit, a tile
/// with a word on it read as too small; 18 is between the two, with two
/// points of air on each side.
#[cfg(target_os = "macos")]
const MENU_BAR_ARTWORK_PT: u32 = 18;
/// Pixels per point the image is drawn at: a Retina menu bar's, so nothing
/// is scaled up there and a 1x display scales down.
#[cfg(target_os = "macos")]
const MENU_BAR_PIXELS_PER_PT: u32 = 2;

fn load_icon() -> Icon {
    let icon_bytes = include_bytes!("../assets/icon.png");
    let img = image::load_from_memory(icon_bytes).expect("Failed to load tray icon");
    let rgba = fit_to_tray(img.to_rgba8());
    let (width, height) = rgba.dimensions();
    Icon::from_rgba(rgba.into_raw(), width, height).expect("Failed to create tray icon")
}

/// The menu bar's image: the icon scaled to [`MENU_BAR_ARTWORK_PT`] in the
/// middle of a transparent [`MENU_BAR_SLOT_PT`] canvas, so the margin is
/// even on all four sides.
#[cfg(target_os = "macos")]
fn fit_to_tray(icon: RgbaImage) -> RgbaImage {
    let canvas = MENU_BAR_SLOT_PT * MENU_BAR_PIXELS_PER_PT;
    let artwork = MENU_BAR_ARTWORK_PT * MENU_BAR_PIXELS_PER_PT;
    let inset = i64::from((canvas - artwork) / 2);
    let scaled = imageops::resize(&icon, artwork, artwork, FilterType::Lanczos3);
    let mut image = RgbaImage::new(canvas, canvas);
    imageops::replace(&mut image, &scaled, inset, inset);
    image
}

/// Windows draws a tray icon edge to edge in a slot of its own and spaces
/// the icons itself, so there the icon goes over whole.
#[cfg(not(target_os = "macos"))]
fn fit_to_tray(icon: RgbaImage) -> RgbaImage {
    icon
}

fn format_alerts_menu_text(total_alerts: usize, locale: &str) -> String {
    if total_alerts == 0 {
        t!("tray.alerts_none", locale = locale).to_string()
    } else if total_alerts == 1 {
        t!("tray.alerts_active_one", locale = locale).to_string()
    } else {
        t!("tray.alerts_active", count = total_alerts, locale = locale).to_string()
    }
}

fn format_quick_connect_label(name: &str, is_active: bool, alert_count: usize) -> String {
    match (alert_count > 0, is_active) {
        (true, true) => format!("⚠ ● {name}"),
        (true, false) => format!("⚠ {name}"),
        (false, true) => format!("● {name}"),
        (false, false) => format!("○ {name}"),
    }
}

fn resolve_alert_jump_server(servers: &[RedisServer], alert_counts: &HashMap<String, usize>) -> Option<String> {
    let ordered_ids: Vec<&str> = servers.iter().map(|s| s.id.as_str()).collect();
    pick_primary_alerting_server(alert_counts, &ordered_ids).map(|(id, _)| id)
}

/// Holds references to dynamic menu items so we can update text without rebuilding.
struct TrayMenuState {
    active_label: MenuItem,
    mem_label: MenuItem,
    ops_label: MenuItem,
    alerts_item: MenuItem,
    server_items: Vec<(String, MenuItem)>,
    server_ids_snapshot: Vec<String>,
}

impl TrayMenuState {
    fn build(servers: &[RedisServer], cx: &App) -> (Menu, Self) {
        let menu = Menu::new();

        // Header
        let _ = menu.append(&MenuItem::with_id(MENU_ID_SHOW, i18n_tray(cx, "header"), true, None));
        let _ = menu.append(&PredefinedMenuItem::separator());

        // Active server info
        let active_label = MenuItem::new(i18n_tray(cx, "active_none"), false, None);
        let mem_label = MenuItem::new(i18n_tray(cx, "mem_none"), false, None);
        let ops_label = MenuItem::new(i18n_tray(cx, "ops_none"), false, None);
        let alerts_item = MenuItem::with_id(MENU_ID_ALERTS, i18n_tray(cx, "alerts_none"), false, None);
        let _ = menu.append(&active_label);
        let _ = menu.append(&mem_label);
        let _ = menu.append(&ops_label);
        let _ = menu.append(&alerts_item);
        let _ = menu.append(&PredefinedMenuItem::separator());

        // Quick Connect submenu
        let quick_connect = Submenu::new(i18n_tray(cx, "quick_connect"), true);
        let mut server_items = Vec::with_capacity(servers.len());
        let mut server_ids_snapshot = Vec::with_capacity(servers.len());
        for server in servers {
            let label = format!("○ {}", server.name);
            let id = format!("{MENU_ID_SERVER_PREFIX}{}", server.id);
            let item = MenuItem::with_id(id, label, true, None);
            let _ = quick_connect.append(&item);
            server_items.push((server.id.clone(), item));
            server_ids_snapshot.push(server.id.clone());
        }
        let _ = menu.append(&quick_connect);

        // New Connection
        let _ = menu.append(&MenuItem::with_id(
            MENU_ID_NEW_CONNECTION,
            i18n_tray(cx, "new_connection"),
            true,
            None,
        ));
        let _ = menu.append(&PredefinedMenuItem::separator());

        // Preferences
        let _ = menu.append(&MenuItem::with_id(
            MENU_ID_PREFERENCES,
            i18n_tray(cx, "preferences"),
            true,
            None,
        ));
        let _ = menu.append(&PredefinedMenuItem::separator());

        // Quit
        let _ = menu.append(&MenuItem::with_id(MENU_ID_QUIT, i18n_tray(cx, "quit"), true, None));

        let state = Self {
            active_label,
            mem_label,
            ops_label,
            alerts_item,
            server_items,
            server_ids_snapshot,
        };
        (menu, state)
    }

    /// Update menu item texts in-place. Returns true if server list changed and a full rebuild is needed.
    fn refresh(
        &self,
        servers: &[RedisServer],
        active: Option<&(String, usize)>,
        active_metrics: Option<&RedisMetrics>,
        alert_counts: &HashMap<String, usize>,
        cx: &App,
    ) -> bool {
        // Check if server list changed (order / membership)
        let current_ids: Vec<&str> = servers.iter().map(|s| s.id.as_str()).collect();
        let snapshot_ids: Vec<&str> = self.server_ids_snapshot.iter().map(|s| s.as_str()).collect();
        if current_ids != snapshot_ids {
            return true;
        }

        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
        let active_id = active.map(|(id, _)| id.as_str());

        // Active selection drives the header, even before metrics arrive.
        if let Some((server_id, db)) = active {
            let server_name = servers
                .iter()
                .find(|s| s.id == *server_id)
                .map(|s| s.name.as_str())
                .unwrap_or(server_id.as_str());
            self.active_label
                .set_text(t!("tray.active", name = server_name, db = db, locale = locale));
            if let Some(m) = active_metrics {
                let mem_value = humansize::format_size(m.used_memory, humansize::DECIMAL);
                self.mem_label
                    .set_text(t!("tray.mem", value = mem_value, locale = locale));
                let ops_text = if m.latency_ms > 100 {
                    t!(
                        "tray.ops_high_latency",
                        value = m.instantaneous_ops_per_sec,
                        locale = locale
                    )
                } else {
                    t!("tray.ops", value = m.instantaneous_ops_per_sec, locale = locale)
                };
                self.ops_label.set_text(ops_text);
            } else {
                self.mem_label.set_text(i18n_tray(cx, "mem_none"));
                self.ops_label.set_text(i18n_tray(cx, "ops_none"));
            }
        } else {
            self.active_label.set_text(i18n_tray(cx, "active_none"));
            self.mem_label.set_text(i18n_tray(cx, "mem_none"));
            self.ops_label.set_text(i18n_tray(cx, "ops_none"));
        }

        let total_alerts: usize = alert_counts.values().sum();
        self.alerts_item.set_text(format_alerts_menu_text(total_alerts, locale));
        self.alerts_item.set_enabled(total_alerts > 0);

        // Quick Connect ● tracks selected_server and ⚠ marks servers with active alerts.
        for (sid, item) in &self.server_items {
            let is_active = active_id == Some(sid.as_str());
            let alert_count = alert_counts.get(sid.as_str()).copied().unwrap_or(0);
            let name = servers
                .iter()
                .find(|s| &s.id == sid)
                .map(|s| s.name.as_str())
                .unwrap_or(sid.as_str());
            item.set_text(format_quick_connect_label(name, is_active, alert_count));
        }

        false
    }
}

type TrayRefreshData = (
    Vec<RedisServer>,
    Option<(String, usize)>,
    Option<RedisMetrics>,
    HashMap<String, usize>,
);

fn collect_refresh_data(cx: &App) -> TrayRefreshData {
    let store = cx.global::<ZedisGlobalStore>().clone();
    let active = store.read(cx).selected_server().map(|(id, db)| (id.clone(), *db));
    let active_metrics = active
        .as_ref()
        .and_then(|(id, _)| get_metrics_cache().latest_metrics(id));
    let servers = get_servers().unwrap_or_else(|e| {
        error!(error = %e, "tray: server list unavailable");
        Vec::new()
    });
    let alert_counts = get_active_alerts_snapshot().snapshot();
    (servers, active, active_metrics, alert_counts)
}

/// Tray menu action sent from the blocking listener thread to the async handler.
enum TrayAction {
    Quit,
    Show,
    OpenAlerts,
    Preferences,
    NewConnection,
    SelectServer(String),
}

fn bring_main_window_to_front(cx: &mut App) {
    cx.activate(true);
    for handle in cx.windows() {
        let _ = handle.update(cx, |_, window, _| window.activate_window());
    }
}

fn handle_tray_action(action: TrayAction, cx: &mut App) -> bool {
    match action {
        TrayAction::Quit => {
            cx.quit();
            return false;
        }
        TrayAction::Show => {
            bring_main_window_to_front(cx);
        }
        TrayAction::OpenAlerts => {
            bring_main_window_to_front(cx);
            let servers = get_servers().unwrap_or_else(|e| {
                error!(error = %e, "tray: server list unavailable");
                Vec::new()
            });
            let alert_counts = get_active_alerts_snapshot().snapshot();
            if let Some(server_id) = resolve_alert_jump_server(&servers, &alert_counts) {
                cx.update_global::<ZedisGlobalStore, ()>(|store: &mut ZedisGlobalStore, cx: &mut App| {
                    store.update(cx, |state: &mut ZedisAppState, cx: &mut Context<ZedisAppState>| {
                        state.open_server_metrics(server_id, cx);
                    });
                });
            }
        }
        TrayAction::Preferences => {
            bring_main_window_to_front(cx);
            // The window itself: `Route::Settings` draws the
            // connections page, which is where this used to land.
            open_settings_window(cx);
        }
        TrayAction::NewConnection => {
            bring_main_window_to_front(cx);
            cx.update_global::<ZedisGlobalStore, ()>(|store: &mut ZedisGlobalStore, cx: &mut App| {
                store.update(cx, |state: &mut ZedisAppState, cx: &mut Context<ZedisAppState>| {
                    // Clear first: clear_selected_server routes Home
                    // with no query, so calling it afterwards would
                    // wipe the `new=true` that opens the dialog.
                    state.clear_selected_server(cx);
                    let mut query = HashMap::new();
                    query.insert("new".to_string(), "true".to_string());
                    state.go_with_query(Route::Home, query, cx);
                });
            });
        }
        TrayAction::SelectServer(server_id) => {
            bring_main_window_to_front(cx);
            // Same server already selected → only bring the window
            // forward; avoid a redundant reconnect/route cycle.
            let already_active = cx
                .global::<ZedisGlobalStore>()
                .read(cx)
                .selected_server()
                .is_some_and(|(id, _)| id == &server_id);
            if !already_active {
                cx.update_global::<ZedisGlobalStore, ()>(|store: &mut ZedisGlobalStore, cx: &mut App| {
                    store.update(cx, |state: &mut ZedisAppState, cx: &mut Context<ZedisAppState>| {
                        let db = state.open_db_for(&server_id);
                        state.connect_server(server_id, db, cx);
                    });
                });
            }
        }
    }
    true
}

fn refresh_tray_menu(state: &Rc<RefCell<TrayMenuState>>, tray: &Rc<tray_icon::TrayIcon>, cx: &App) {
    let (servers, active, active_metrics, alert_counts) = collect_refresh_data(cx);
    let need_rebuild = state
        .borrow()
        .refresh(&servers, active.as_ref(), active_metrics.as_ref(), &alert_counts, cx);
    if need_rebuild {
        let (new_menu, new_state) = TrayMenuState::build(&servers, cx);
        new_state.refresh(&servers, active.as_ref(), active_metrics.as_ref(), &alert_counts, cx);
        *state.borrow_mut() = new_state;
        tray.set_menu(Some(Box::new(new_menu)));
    }
}

pub fn init_tray(cx: &mut App) {
    let icon = load_icon();
    let servers = get_servers().unwrap_or_else(|e| {
        error!(error = %e, "tray: server list unavailable");
        Vec::new()
    });
    let (menu, menu_state) = TrayMenuState::build(&servers, cx);

    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip("Zedis")
        .with_icon(icon)
        .build();

    match tray {
        Ok(tray) => {
            let tray = Rc::new(tray);
            let state = Rc::new(RefCell::new(menu_state));

            // Paint the initial selection / metrics immediately.
            refresh_tray_menu(&state, &tray, cx);

            // Channel for sending actions from blocking thread to async handler
            let (action_tx, action_rx) = channel::unbounded::<TrayAction>();

            // Task 1: Blocking event listener on a dedicated thread (zero CPU when idle)
            std::thread::spawn(move || {
                let receiver = MenuEvent::receiver();
                loop {
                    let Ok(event) = receiver.recv() else {
                        return;
                    };
                    let id_str = event.id().0.clone();
                    let action = match id_str.as_str() {
                        MENU_ID_QUIT => TrayAction::Quit,
                        MENU_ID_SHOW => TrayAction::Show,
                        MENU_ID_ALERTS => TrayAction::OpenAlerts,
                        MENU_ID_PREFERENCES => TrayAction::Preferences,
                        MENU_ID_NEW_CONNECTION => TrayAction::NewConnection,
                        id if id.starts_with(MENU_ID_SERVER_PREFIX) => {
                            let server_id = id.strip_prefix(MENU_ID_SERVER_PREFIX).unwrap_or("").to_string();
                            TrayAction::SelectServer(server_id)
                        }
                        _ => continue,
                    };
                    if action_tx.send_blocking(action).is_err() {
                        return;
                    }
                }
            });

            // Task 2: Async handler for tray actions (processes events from the channel)
            {
                let tray = Rc::clone(&tray);
                let state = Rc::clone(&state);
                cx.spawn(async move |cx| {
                    loop {
                        let Ok(action) = action_rx.recv().await else {
                            return;
                        };
                        cx.update(|cx| {
                            if !handle_tray_action(action, cx) {
                                return;
                            }
                            // GlobalEvent subscription also refreshes; this covers actions
                            // that don't emit (Show) and keeps the menu snappy after a click.
                            refresh_tray_menu(&state, &tray, cx);
                        });
                    }
                })
                .detach();
            }

            // Event-driven refresh: selection / disconnect / server list / active
            // alerts push immediately. Metrics still rely on the periodic tick below.
            let global_state = cx.global::<ZedisGlobalStore>().state();
            {
                let tray = Rc::clone(&tray);
                let state = Rc::clone(&state);
                let subscription: Subscription = cx.subscribe(&global_state, move |_entity, event, cx| {
                    if matches!(
                        event,
                        GlobalEvent::ServerSelected(_, _) | GlobalEvent::ServerListUpdated | GlobalEvent::AlertsUpdated
                    ) {
                        refresh_tray_menu(&state, &tray, cx);
                    }
                });
                // Tray lives for the process lifetime; keep the listener with it.
                std::mem::forget(subscription);
            }

            // Periodic metrics refresh (mem / OPS). Selection is event-driven
            // above, so this only keeps live stats current.
            cx.spawn(async move |cx| {
                loop {
                    cx.background_executor().timer(pacing::TRAY_REFRESH_INTERVAL).await;
                    cx.update(|cx| {
                        refresh_tray_menu(&state, &tray, cx);
                    });
                }
            })
            .detach();
        }
        Err(e) => {
            error!(error = %e, "Failed to create tray icon");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::save_servers;
    use crate::test_support::{hold_the_alert_snapshot, hold_the_server_list, init_ui};
    use gpui::TestAppContext;
    #[cfg(target_os = "macos")]
    use image::Rgba;

    /// The menu bar gets a canvas as tall as its slot with the icon inset in
    /// the middle: an image that reached the edges again would be the tile
    /// that touched the bar top and bottom.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_menu_bar_image_insets_the_icon_evenly() {
        let icon = RgbaImage::from_pixel(128, 128, Rgba([10, 20, 30, 255]));
        let image = fit_to_tray(icon);

        let canvas = MENU_BAR_SLOT_PT * MENU_BAR_PIXELS_PER_PT;
        let inset = (MENU_BAR_SLOT_PT - MENU_BAR_ARTWORK_PT) * MENU_BAR_PIXELS_PER_PT / 2;
        assert_eq!(image.dimensions(), (canvas, canvas));
        assert!(inset > 0, "the artwork has to be smaller than its slot");
        for (x, y, pixel) in image.enumerate_pixels() {
            let inside = (inset..canvas - inset).contains(&x) && (inset..canvas - inset).contains(&y);
            if inside {
                assert!(pixel[3] > 250, "({x}, {y}) is part of the icon");
            } else {
                assert_eq!(pixel[3], 0, "({x}, {y}) is margin");
            }
        }
    }

    #[test]
    fn quick_connect_label_prefixes_alerting_and_active_servers() {
        assert_eq!(format_quick_connect_label("prod", false, 0), "○ prod");
        assert_eq!(format_quick_connect_label("prod", true, 0), "● prod");
        assert_eq!(format_quick_connect_label("prod", false, 2), "⚠ prod");
        assert_eq!(format_quick_connect_label("prod", true, 2), "⚠ ● prod");
    }

    #[test]
    fn alerts_menu_text_formats_zero_singular_and_plural_counts() {
        assert_eq!(format_alerts_menu_text(0, "en"), "  Alerts: none");
        assert_eq!(format_alerts_menu_text(1, "en"), "  ⚠ 1 active alert");
        assert_eq!(format_alerts_menu_text(3, "en"), "  ⚠ 3 active alerts");
    }

    #[gpui::test]
    fn clicking_tray_alerts_routes_to_highest_or_first_alerting_server_metrics(cx: &mut TestAppContext) {
        let _server_guard = hold_the_server_list();
        let _alert_guard = hold_the_alert_snapshot();
        init_ui(cx);
        get_active_alerts_snapshot().clear();

        let servers = vec![
            RedisServer {
                id: "tray-srv-1".to_string(),
                name: "Primary".to_string(),
                host: "127.0.0.1".to_string(),
                port: 6379,
                sort_order: Some(0),
                ..Default::default()
            },
            RedisServer {
                id: "tray-srv-2".to_string(),
                name: "Cache".to_string(),
                host: "127.0.0.1".to_string(),
                port: 6380,
                sort_order: Some(1),
                ..Default::default()
            },
        ];
        smol::block_on(save_servers(servers)).expect("save servers");

        // Tied at 1 alert: first configured server (`tray-srv-1`) wins.
        let jumped: Rc<RefCell<Vec<String>>> = Rc::default();
        cx.update(|cx| {
            let store = cx.global::<ZedisGlobalStore>().state();
            let jumped = jumped.clone();
            cx.subscribe(&store, move |_, event, _| {
                if let GlobalEvent::OpenServerMetrics(id) = event {
                    jumped.borrow_mut().push(id.to_string());
                }
            })
            .detach();
        });

        let snap = get_active_alerts_snapshot();
        snap.set_server_alerts("tray-srv-1", 1);
        snap.set_server_alerts("tray-srv-2", 1);
        cx.update(|cx| {
            assert!(handle_tray_action(TrayAction::OpenAlerts, cx));
        });
        cx.run_until_parked();
        assert_eq!(*jumped.borrow(), vec!["tray-srv-1".to_string()]);

        // Higher alert count (`tray-srv-2` = 3) overrides server order.
        snap.set_server_alerts("tray-srv-2", 3);
        cx.update(|cx| {
            assert!(handle_tray_action(TrayAction::OpenAlerts, cx));
        });
        cx.run_until_parked();
        assert_eq!(
            *jumped.borrow(),
            vec!["tray-srv-1".to_string(), "tray-srv-2".to_string()]
        );

        snap.clear();
        smol::block_on(save_servers(Vec::new())).expect("restore servers");
    }
}
