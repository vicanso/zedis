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

//! Empty-state onboarding hero and one-line quick connect bar for `ZedisServers`.
//!
//! Split out of `servers.rs` to keep the main list view concise; parses
//! `host[:port]`, IPv6, Unix socket paths, cluster seed lists, and
//! `redis://` / `rediss://` / `valkey://` / `valkeys://` URIs, saves with a
//! computed default name, and connects immediately.

use super::*;
use crate::connection::{form_fields_from_pasted_host, is_connection_uri};
use crate::helpers::hot_key_label;
use crate::states::default_server_name;
use gpui::rems;
use gpui_kit::TestSupportExt;
use indexmap::IndexMap;
use std::net::IpAddr;
use url::Url;

pub(super) const SERVERS_QUICK_CONNECT_INPUT_ID: &str = "servers-quick-connect-input";
pub(super) const SERVERS_QUICK_CONNECT_BTN_ID: &str = "servers-quick-connect-btn";
#[cfg(test)]
pub(super) const SERVERS_QUICK_CONNECT_ERR_ID: &str = "servers-quick-connect-error";
#[cfg(not(test))]
const SERVERS_QUICK_CONNECT_ERR_ID: &str = "servers-quick-connect-error";
#[cfg(test)]
pub(super) const SERVERS_EMPTY_STEPS_ID: &str = "servers-empty-steps";
#[cfg(not(test))]
const SERVERS_EMPTY_STEPS_ID: &str = "servers-empty-steps";

const MAX_QUICK_CONNECT_LEN: usize = 1024;

#[derive(Debug, PartialEq)]
pub(super) enum QuickConnectError {
    Empty,
    InvalidSyntax,
    Import(ImportError),
}

fn validate_single_endpoint(segment: &str) -> bool {
    if segment.is_empty() || segment.contains(['/', '?', '#']) {
        return false;
    }
    if segment.parse::<IpAddr>().is_ok() {
        return true;
    }
    let candidate = format!("redis://{segment}");
    let Ok(parsed) = Url::parse(&candidate) else {
        return false;
    };
    parsed.host_str().is_some_and(|host| !host.is_empty())
        && parsed.path().is_empty()
        && parsed.query().is_none()
        && parsed.fragment().is_none()
}

fn server_from_quick_fields(fields: &[(&str, &str)]) -> RedisServer {
    let mut values = IndexMap::with_capacity(fields.len());
    for (k, v) in fields {
        values.insert((*k).to_string(), (*v).to_string());
    }
    let mut server = RedisServer::from_form_data("", &values);
    server.name = default_server_name(&server);
    server
}

/// Parses a single-line quick-connect target into a `RedisServer` ready to save
/// with its default name (`host:port`, socket path, or primary seed).
pub(super) fn parse_quick_connect_input(raw: &str) -> Result<RedisServer, QuickConnectError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(QuickConnectError::Empty);
    }
    if is_connection_uri(trimmed) {
        let mut server = RedisServer::from_import_uri(trimmed).map_err(QuickConnectError::Import)?;
        server.name = default_server_name(&server);
        return Ok(server);
    }
    if trimmed.len() > MAX_QUICK_CONNECT_LEN || !trimmed.is_ascii() {
        return Err(QuickConnectError::InvalidSyntax);
    }
    if let Some((scheme, _)) = trimmed.split_once("://") {
        if trimmed.contains(char::is_whitespace) {
            return Err(QuickConnectError::InvalidSyntax);
        }
        if scheme.eq_ignore_ascii_case("unix") || scheme.eq_ignore_ascii_case("redis+unix") {
            let parsed =
                Url::parse(trimmed).map_err(|e| QuickConnectError::Import(ImportError::InvalidUri(e.to_string())))?;
            let path = parsed.path().trim();
            if path.is_empty() || path == "/" {
                return Err(QuickConnectError::InvalidSyntax);
            }
            return Ok(server_from_quick_fields(&[("host", trimmed)]));
        }
        return Err(QuickConnectError::Import(ImportError::UnsupportedScheme(
            scheme.to_string(),
        )));
    }
    if trimmed.starts_with('/') {
        if trimmed.contains(char::is_whitespace) {
            return Err(QuickConnectError::InvalidSyntax);
        }
        return Ok(server_from_quick_fields(&[("host", trimmed)]));
    }
    if trimmed.contains(',') {
        let all_valid = trimmed
            .split(',')
            .map(str::trim)
            .all(|seg| !seg.is_empty() && !seg.contains(char::is_whitespace) && validate_single_endpoint(seg));
        if !all_valid {
            return Err(QuickConnectError::InvalidSyntax);
        }
        return Ok(server_from_quick_fields(&[("host", trimmed)]));
    }
    if trimmed.contains(char::is_whitespace) {
        return Err(QuickConnectError::InvalidSyntax);
    }
    if let Some(fields) = form_fields_from_pasted_host(trimmed) {
        let mut values = IndexMap::new();
        for (field, value) in fields {
            if field != "name" {
                values.insert(field.to_string(), value);
            }
        }
        let mut server = RedisServer::from_form_data("", &values);
        server.name = default_server_name(&server);
        return Ok(server);
    }
    if !validate_single_endpoint(trimmed) {
        return Err(QuickConnectError::InvalidSyntax);
    }
    Ok(server_from_quick_fields(&[("host", trimmed)]))
}

fn quick_connect_error_message(cx: &App, err: &QuickConnectError) -> SharedString {
    match err {
        QuickConnectError::Empty | QuickConnectError::InvalidSyntax => i18n_servers(cx, "quick_connect_invalid"),
        QuickConnectError::Import(import_err) => import_error_message(cx, import_err),
    }
}

impl ZedisServers {
    pub(super) fn submit_quick_connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if account_is_read_only() {
            return;
        }
        let raw = self.quick_connect_state.read(cx).value().to_string();
        match parse_quick_connect_input(&raw) {
            Ok(server) => {
                self.quick_connect_error = None;
                cx.update_global::<ZedisGlobalStore, ()>(|store, cx| {
                    store.update(cx, |state, cx| state.upsert_server_and_connect(server, cx));
                });
                cx.notify();
            }
            Err(QuickConnectError::Empty) => {
                self.quick_connect_state.update(cx, |state, cx| state.focus(window, cx));
            }
            Err(err) => {
                self.quick_connect_error = Some(quick_connect_error_message(cx, &err));
                cx.notify();
            }
        }
    }

    /// Empty-state onboarding hero shown when no servers are configured yet:
    /// quick connect bar, Add / Import actions, and the 3-step getting-started
    /// list (replacing the old modal welcome dialog and first-connect toast).
    pub(super) fn render_empty(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let danger = cx.theme().red;
        let may_change = !account_is_read_only();
        let add_label = i18n_servers(cx, "empty_add");
        let import_label = i18n_servers(cx, "empty_import");
        let connect_label = i18n_servers(cx, "quick_connect_button");
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
        let steps: [SharedString; 3] = [
            i18n_servers(cx, "empty_step_connect"),
            i18n_servers(cx, "empty_step_browse"),
            t!(
                "servers.empty_step_tools",
                palette = hot_key_label("command_palette").unwrap_or_default(),
                locale = &locale
            )
            .to_string()
            .into(),
        ];
        // Stay a touch shorter than the viewport so centering doesn't add a
        // scrollbar (the parent scroll box wraps us in its own padding).
        let min_h = (window.viewport_size().height - px(96.)).max(px(380.));

        v_flex()
            .id("servers-empty-page")
            .role(Role::Region)
            .track_focus(&self.focus_handle)
            .w_full()
            .min_h(min_h)
            .items_center()
            .justify_center()
            .gap_3()
            .px_4()
            .child(
                Icon::new(IconName::DatabaseZap)
                    .with_size(px(56.))
                    .text_color(muted.alpha(0.5)),
            )
            .child(
                Label::new(i18n_servers(cx, "empty_title"))
                    .text_lg()
                    .font_medium()
                    .text_color(cx.theme().foreground),
            )
            .child(
                div().w_full().max_w(rems(36.)).child(
                    Label::new(i18n_servers(
                        cx,
                        if may_change {
                            "empty_hint"
                        } else {
                            "empty_hint_read_only"
                        },
                    ))
                    .text_sm()
                    .text_color(muted)
                    .whitespace_normal()
                    .text_center(),
                ),
            )
            .when(may_change, |page| {
                page.child(
                    v_flex()
                        .w_full()
                        .max_w(rems(32.))
                        .mt_2()
                        .gap_1p5()
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .gap_2()
                                .child(
                                    div().flex_1().min_w_0().child(
                                        Input::new(&self.quick_connect_state)
                                            .id(SERVERS_QUICK_CONNECT_INPUT_ID)
                                            .appearance(true),
                                    ),
                                )
                                .child(
                                    Button::new(SERVERS_QUICK_CONNECT_BTN_ID)
                                        .primary()
                                        .label(connect_label)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.submit_quick_connect(window, cx);
                                        })),
                                ),
                        )
                        .when_some(self.quick_connect_error.clone(), |col, error| {
                            col.child(
                                Label::new(error)
                                    .id(SERVERS_QUICK_CONNECT_ERR_ID)
                                    .text_xs()
                                    .text_color(danger)
                                    .whitespace_normal(),
                            )
                        }),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .pt_1()
                        .child(
                            Button::new(SERVERS_EMPTY_ADD_ID)
                                .outline()
                                .small()
                                .icon(IconName::Plus)
                                .label(add_label)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.add_or_update_server_dialog(
                                        &RedisServer {
                                            port: DEFAULT_REDIS_PORT,
                                            ..Default::default()
                                        },
                                        window,
                                        cx,
                                    );
                                })),
                        )
                        .child(
                            Button::new("servers-empty-import")
                                .outline()
                                .small()
                                .icon(IconName::Upload)
                                .label(import_label)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.import_server_dialog(window, cx);
                                })),
                        ),
                )
                .child(
                    v_flex()
                        .id(SERVERS_EMPTY_STEPS_ID)
                        .test_support()
                        .w_full()
                        .max_w(rems(32.))
                        .mt_2()
                        .px_4()
                        .py_3()
                        .gap_1p5()
                        .rounded(cx.theme().radius_lg)
                        .bg(card_background(cx))
                        .border_1()
                        .border_color(cx.theme().border)
                        .children(steps.into_iter().enumerate().map(|(idx, step)| {
                            Label::new(step)
                                .id(SharedString::from(format!("servers-empty-step-{idx}")))
                                .text_xs()
                                .text_color(muted)
                                .whitespace_normal()
                        })),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::set_servers_cache;
    use crate::states::Route;
    use crate::test_support::{hold_the_server_list, init_ui};
    use gpui::{AnyWindowHandle, TestAppContext, size};
    use gpui_kit::component::Root;
    use gpui_kit::test::TestWindowExt;
    use std::time::{Duration, Instant};

    #[test]
    fn quick_connect_parser_accepts_hosts_uris_sockets_and_seeds() {
        let simple = parse_quick_connect_input("127.0.0.1:6380").expect("host:port");
        assert_eq!(simple.host, "127.0.0.1");
        assert_eq!(simple.port, 6380);
        assert_eq!(simple.name, "127.0.0.1:6380");

        let bare = parse_quick_connect_input("redis.internal").expect("bare host");
        assert_eq!(bare.host, "redis.internal");
        assert_eq!(bare.port, 6379);
        assert_eq!(bare.name, "redis.internal:6379");

        let uri = parse_quick_connect_input("rediss://alice:s3cret@cache.example:6381/3").expect("rediss uri");
        assert_eq!(uri.host, "cache.example");
        assert_eq!(uri.port, 6381);
        assert_eq!(uri.tls, Some(true));
        assert_eq!(uri.default_db, Some(3));
        assert_eq!(uri.name, "cache.example:6381");

        let sock = parse_quick_connect_input("/var/run/redis.sock").expect("unix socket");
        assert_eq!(sock.host, "/var/run/redis.sock");
        assert_eq!(sock.name, "/var/run/redis.sock");

        let seeds = parse_quick_connect_input("node1:7000, node2:7001").expect("cluster seeds");
        assert_eq!(seeds.host, "node1:7000, node2:7001");
        assert_eq!(seeds.name, "node1:7000");

        assert_eq!(parse_quick_connect_input("   "), Err(QuickConnectError::Empty));
        assert_eq!(
            parse_quick_connect_input("bad host"),
            Err(QuickConnectError::InvalidSyntax)
        );
        assert!(matches!(
            parse_quick_connect_input("http://127.0.0.1:6379"),
            Err(QuickConnectError::Import(ImportError::UnsupportedScheme(_)))
        ));
    }

    #[gpui::test]
    fn empty_hero_renders_quick_connect_steps_and_connects_on_submit(cx: &mut TestAppContext) {
        init_ui(cx);
        let _list = hold_the_server_list();
        set_servers_cache(Vec::new());
        let mut servers = None;
        let window: AnyWindowHandle = cx
            .open_window(size(px(960.), px(600.)), |window, cx| {
                let view = cx.new(|cx| ZedisServers::new(window, cx));
                servers = Some(view.clone());
                Root::new(view, window, cx)
            })
            .into();
        let servers = servers.expect("the window built the page");
        cx.run_until_parked();

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let input_bounds = window.find(SERVERS_QUICK_CONNECT_INPUT_ID).bounds();
            let btn_bounds = window.find(SERVERS_QUICK_CONNECT_BTN_ID).bounds();
            assert!(window.find(SERVERS_EMPTY_ADD_ID).visible());
            let steps_bounds = window.find(SERVERS_EMPTY_STEPS_ID).bounds();
            let quick_row_center_x = (input_bounds.left() + btn_bounds.right()) * 0.5;
            assert!(
                (steps_bounds.center().x - quick_row_center_x).abs() < px(2.),
                "steps frame ({steps_bounds:?}) should share the quick-connect center axis ({quick_row_center_x:?})"
            );
            assert!(window.try_find(SERVERS_QUICK_CONNECT_ERR_ID).is_none());
        })
        .expect("the window is open");

        // Invalid syntax shows inline error without creating a server.
        cx.update_window(window, |_, window, cx| {
            servers.update(cx, |view, cx| {
                view.quick_connect_state
                    .update(cx, |input, cx| input.set_value("not valid host", window, cx));
            });
            window.click(SERVERS_QUICK_CONNECT_BTN_ID, cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find(SERVERS_QUICK_CONNECT_ERR_ID).visible());
        })
        .expect("the window is open");

        // Valid quick-connect input saves with default host:port name and routes to Server.
        let saved = std::rc::Rc::new(std::cell::Cell::new(false));
        cx.update(|cx| {
            let global = cx.global::<ZedisGlobalStore>().state();
            let saved = saved.clone();
            cx.subscribe(&global, move |_, event, _| {
                if matches!(event, GlobalEvent::ServerListUpdated) {
                    saved.set(true);
                }
            })
            .detach();
        });
        cx.executor().allow_parking();
        cx.update_window(window, |_, window, cx| {
            servers.update(cx, |view, cx| {
                view.quick_connect_state
                    .update(cx, |input, cx| input.set_value("127.0.0.1:46399", window, cx));
            });
            window.click(SERVERS_QUICK_CONNECT_BTN_ID, cx);
        })
        .expect("the window is open");

        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            cx.run_until_parked();
            if saved.get() || Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(saved.get(), "quick connect saved the server");
        let list = get_servers().expect("saved servers readable");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "127.0.0.1:46399");
        assert_eq!(list[0].host, "127.0.0.1");
        assert_eq!(list[0].port, 46399);
        let expected_id = list[0].id.clone();
        cx.update(|cx| {
            let state = cx.global::<ZedisGlobalStore>().read(cx);
            assert_eq!(
                state.route(),
                Route::Server {
                    id: expected_id.into(),
                    db: 0,
                    view: crate::states::ServerView::Editor,
                }
            );
        });
    }
}
