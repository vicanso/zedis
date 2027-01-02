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

//! The add / edit server dialog: every field of a [`RedisServer`] entry, its
//! validation, the Test button and the save.
//!
//! Split out of `servers.rs` as standalone modal helpers so the connection form
//! can open over any route without navigating back to `Route::Home`.

use super::*;
use crate::connection::{
    SERVER_TYPE_AUTO, SERVER_TYPE_SENTINEL, SshJumpValidationError, form_fields_from_pasted_host, is_connection_uri,
    validate_ssh_jump,
};
use gpui::{Pixels, rems};
use rust_i18n::t;
use zedis_db::get_alert_rules_manager;

/// The server types a Sentinel's settings apply to: named outright, or Auto,
/// which discovers one. Standalone and Cluster entries have no master name.
const SENTINEL_CAPABLE_TYPES: [usize; 2] = [SERVER_TYPE_AUTO, SERVER_TYPE_SENTINEL];

/// Clamp the server form dialog height so short viewports keep a usable body
/// (`360px` floor) while large windows cap comfortably at `600px`.
fn server_form_dialog_max_height(window_height: Pixels) -> Pixels {
    (window_height - px(300.0)).min(px(600.0)).max(px(360.0))
}

/// Inline validator for optional positive whole-number settings (blank clears
/// the override so the entry inherits global or auto-detected defaults).
fn validate_optional_positive_int<T>(value: &str, err_msg: &SharedString) -> Option<SharedString>
where
    T: std::str::FromStr + PartialOrd + From<u8>,
{
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.parse::<T>().ok().is_some_and(|n| n > T::from(0)) {
        return None;
    }
    Some(err_msg.clone())
}

/// Open the Add / Edit server form as a modal dialog over the current window.
pub(crate) fn open_server_form_dialog(redis_server: &RedisServer, window: &mut Window, cx: &mut App) {
    // Every way here is hidden from a read-only bridge account, whose
    // save the bridge would refuse; a route or a shortcut is not.
    if account_is_read_only() || window.has_active_dialog(cx) {
        return;
    }
    let server_id = redis_server.id.clone();
    let foot_server_id = server_id.clone();
    let is_new = server_id.is_empty();

    let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
    // Separate entity so suffix builder and foot_actions can safely read it
    // during ZedisForm render without a re-entrant borrow.
    let candidates: gpui::Entity<Vec<gpui::SharedString>> = cx.new(|_| Vec::new());
    let candidates_for_suffix = candidates.clone();
    let fetch_locale = locale.clone();
    // Tracks the active Test connection task so `Test` shows a loading spinner
    // while `Cancel` remains enabled and aborts/closes cleanly.
    let test_task: gpui::Entity<Option<gpui::Task<()>>> = cx.new(|_| None);
    let test_task_for_foot = test_task.clone();
    let test_task_for_cancel = test_task.clone();

    let fields: Vec<ZedisFormField> = [
        address_fields(redis_server, cx),
        sentinel_fields(redis_server, candidates_for_suffix, fetch_locale, cx),
        note_fields(redis_server, cx),
        tls_fields(redis_server, cx),
        ssh_fields(redis_server, cx),
        connection_fields(redis_server, cx),
        safety_fields(redis_server, cx),
        key_tree_fields(redis_server, cx),
        sharing_fields(redis_server, is_new, cx),
    ]
    .into_iter()
    .flatten()
    .collect();
    let title = if is_new {
        i18n_servers(cx, "add_server_title")
    } else {
        i18n_servers(cx, "update_server_title")
    };
    let max_h = server_form_dialog_max_height(window.bounds().size.height);

    ZedisFormOptions::new(fields)
        .title(title)
        .tabs(vec![
            i18n_servers(cx, "tab_general"),
            i18n_servers(cx, "tab_tls"),
            i18n_servers(cx, "tab_ssh"),
            i18n_servers(cx, "tab_advanced"),
            i18n_servers(cx, "tab_safety"),
            i18n_servers(cx, "tab_keys"),
        ])
        .required_error_msg(i18n_common(cx, "required_field"))
        // The button says what it does: add the entry, or save the edit.
        .confirm_label(i18n_common(cx, if is_new { "add" } else { "save" }))
        .cancel_label(i18n_common(cx, "cancel"))
        .dialog_width(rems(38.0).to_pixels(window.rem_size()))
        .dialog_max_height(max_h)
        .foot_actions(move |_window, cx: &mut Context<zedis_ui::ZedisForm>| {
            // Candidate master names populated by the suffix fetch button.
            let current_candidates = candidates.read(cx).clone();
            let candidates_for_foot = candidates.clone();

            let mut items: Vec<gpui::AnyElement> = vec![];
            for name in &current_candidates {
                let n = name.clone();
                let c = candidates_for_foot.clone();
                items.push(
                    Button::new(format!("mc-{n}"))
                        .xsmall()
                        .ghost()
                        .label(n.clone())
                        .on_click(cx.listener(move |form, _, _, cx| {
                            form.schedule_field_update("master_name".into(), n.clone());
                            c.update(cx, |v, _| v.clear());
                            cx.notify();
                        }))
                        .into_any_element(),
                );
            }
            items.extend(form_foot_actions(&foot_server_id, &test_task_for_foot, cx));
            items
        })
        .on_dialog_cancel(move |cx| {
            test_task_for_cancel.update(cx, |slot, _| {
                *slot = None;
            });
        })
        .on_dialog_submit(move |values, _window, cx| {
            let values: indexmap::IndexMap<String, String> =
                values.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
            let redis_server = RedisServer::from_form_data(&server_id, &values);
            cx.update_global::<ZedisGlobalStore, ()>(|store, cx| {
                store.update(cx, |state, cx| {
                    if is_new {
                        state.upsert_server_and_connect(redis_server, cx);
                    } else {
                        state.upsert_server(redis_server, cx);
                    }
                })
            });
            true
        })
        .open_dialog(window, cx);
}

/// Resolve a [`ServerFormRequest`] and open the modal server form dialog.
pub(crate) fn open_server_form_for_request(request: &ServerFormRequest, window: &mut Window, cx: &mut App) {
    match request {
        ServerFormRequest::New => {
            let server = RedisServer {
                port: DEFAULT_REDIS_PORT,
                ..Default::default()
            };
            open_server_form_dialog(&server, window, cx);
        }
        ServerFormRequest::Edit(server_id) => {
            if let Ok(server) = get_server(server_id.as_ref()) {
                open_server_form_dialog(&server, window, cx);
            }
        }
        ServerFormRequest::Clone(server_id) => {
            if let Ok(server) = get_server(server_id.as_ref()) {
                let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
                open_server_form_dialog(&clone_of(&server, &locale), window, cx);
            }
        }
    }
}

/// The General tab's first run: the optional name, address, default DB, and credentials.
fn address_fields(redis_server: &RedisServer, cx: &App) -> Vec<ZedisFormField> {
    let host_invalid_msg = i18n_common(cx, "host_invalid");
    let validate_host = move |s: &str| {
        if s.len() <= 1024 && s.is_ascii() {
            return None;
        }
        Some(host_invalid_msg.clone())
    };
    let port_invalid_msg = i18n_common(cx, "port_invalid");
    let validate_port = move |s: &str| {
        if s.trim().parse::<u16>().ok().is_some_and(|p| p > 0) {
            return None;
        }
        Some(port_invalid_msg.clone())
    };
    let default_db_invalid_msg = i18n_servers(cx, "default_db_invalid");
    // Empty unpins; anything else must be a u16. The upper bound can't be
    // checked here — the server's real DB count is only known once
    // connected — so an in-range-but-nonexistent DB is left to Redis to
    // reject at SELECT.
    let validate_default_db = move |s: &str| {
        let s = s.trim();
        if s.is_empty() || s.parse::<u16>().is_ok() {
            return None;
        }
        Some(default_db_invalid_msg.clone())
    };
    vec![
        ZedisFormField::new("name", i18n_common(cx, "name"))
            .default_value(redis_server.name.clone())
            .placeholder(i18n_servers(cx, "name_placeholder"))
            // Pasting a Redis/Valkey URI into Name while Host is empty fills
            // all connection fields and keeps plaintext credentials out of Name.
            .on_paste(|text, form, cx| {
                if !form.get_field_value("host", cx).trim().is_empty() || !is_connection_uri(text) {
                    return None;
                }
                let fields = form_fields_from_pasted_host(text)?
                    .into_iter()
                    .map(|(field, value)| (field.into(), value.into()))
                    .collect();
                Some(fields)
            })
            .focus()
            .tab_index(0),
        ZedisFormField::new("host", i18n_common(cx, "host"))
            .default_value(redis_server.host.clone())
            .placeholder(i18n_common(cx, "host_placeholder"))
            .tab_index(0)
            // Host and port are one address: one row, the port a
            // quarter of it.
            .span(9)
            .validate(validate_host)
            // A connection string pasted here fills the fields it names —
            // the Name only while it is empty, so an edit keeps its own.
            .on_paste(|text, form, cx| {
                let name_filled = !form.get_field_value("name", cx).trim().is_empty();
                let fields = form_fields_from_pasted_host(text)?
                    .into_iter()
                    .filter(|(field, _)| !(name_filled && *field == "name"))
                    .map(|(field, value)| (field.into(), value.into()))
                    .collect();
                Some(fields)
            })
            .required(),
        ZedisFormField::new("port", i18n_common(cx, "port"))
            .default_value(redis_server.port.to_string())
            .placeholder(i18n_common(cx, "port_placeholder"))
            .validate(validate_port)
            .required()
            .span(3)
            .tab_index(0),
        ZedisFormField::new("default_db", i18n_servers(cx, "default_db"))
            .default_value(redis_server.default_db.map(|n| n.to_string()).unwrap_or_default())
            .placeholder(i18n_servers(cx, "default_db_placeholder"))
            .validate(validate_default_db)
            .tab_index(0),
        ZedisFormField::new("username", i18n_common(cx, "username"))
            .default_value(redis_server.username.clone().unwrap_or_default())
            .tab_index(0)
            .placeholder(i18n_common(cx, "username_placeholder")),
        ZedisFormField::new("password", i18n_common(cx, "password"))
            .default_value(redis_server.password.clone().unwrap_or_default())
            .placeholder(i18n_common(cx, "password_placeholder"))
            .tab_index(0)
            .mask(),
    ]
}

/// The Advanced tab's first run: the server type, and the Sentinel
/// settings that follow it — the master name, which a button can fetch
/// from the address, and the sentinel's own credentials.
fn sentinel_fields(
    redis_server: &RedisServer,
    candidates_for_suffix: gpui::Entity<Vec<SharedString>>,
    fetch_locale: String,
    cx: &App,
) -> Vec<ZedisFormField> {
    let server_type_list = i18n_servers(cx, "server_type_list");
    vec![
        // tab advanced. The server type leads it, and the Sentinel
        // settings follow the type: they are offered for Auto (which
        // finds a Sentinel by itself) and Sentinel, and dropped for
        // Standalone and Cluster, where a master name means nothing.
        // They used to sit on the General tab of every entry.
        ZedisFormField::new("server_type", i18n_servers(cx, "server_type"))
            .default_value(redis_server.server_type.unwrap_or(0).to_string())
            .options(
                server_type_list
                    .split(" ")
                    .map(|s| s.to_string().into())
                    .collect::<Vec<SharedString>>(),
            )
            .tab_index(3)
            .field_type(ZedisFormFieldType::RadioGroup),
        ZedisFormField::new("master_name", i18n_servers(cx, "master_name"))
            .default_value(redis_server.master_name.clone().unwrap_or_default())
            .placeholder(i18n_servers(cx, "master_name_placeholder"))
            .visible_on("server_type", &SENTINEL_CAPABLE_TYPES)
            .tab_index(3)
            .suffix({
                let candidates = candidates_for_suffix.clone();
                let locale = fetch_locale.clone();
                let search_tooltip = i18n_common(cx, "search");
                move |_window, cx: &mut gpui::Context<zedis_ui::ZedisForm>| {
                    let candidates = candidates.clone();
                    let locale = locale.clone();
                    Button::new("fetch-master-names")
                        .ghost()
                        .icon(Icon::new(IconName::Search))
                        .xsmall()
                        .tooltip(search_tooltip.clone())
                        .on_click(cx.listener(move |form, _, _, cx| {
                            fetch_master_names(form, candidates.clone(), locale.clone(), cx);
                        }))
                }
            }),
        // Sentinel-only, so they follow the master name: a sentinel with
        // credentials of its own is the exception, not the rule.
        ZedisFormField::new("sentinel_username", i18n_servers(cx, "sentinel_username"))
            .default_value(redis_server.sentinel_username.clone().unwrap_or_default())
            .placeholder(i18n_servers(cx, "sentinel_username_placeholder"))
            .visible_on("server_type", &SENTINEL_CAPABLE_TYPES)
            .visible_when_filled("master_name")
            .tab_index(3),
        ZedisFormField::new("sentinel_password", i18n_servers(cx, "sentinel_password"))
            .default_value(redis_server.sentinel_password.clone().unwrap_or_default())
            .placeholder(i18n_servers(cx, "sentinel_password_placeholder"))
            .visible_on("server_type", &SENTINEL_CAPABLE_TYPES)
            .visible_when_filled("master_name")
            .tab_index(3)
            .mask(),
    ]
}

/// The General tab's second run: the description and the group.
fn note_fields(redis_server: &RedisServer, cx: &App) -> Vec<ZedisFormField> {
    vec![
        ZedisFormField::new("description", i18n_common(cx, "description"))
            .default_value(redis_server.description.clone().unwrap_or_default())
            .placeholder(i18n_common(cx, "description_placeholder"))
            .tab_index(0),
        ZedisFormField::new("group", i18n_servers(cx, "group"))
            .default_value(redis_server.group.clone().unwrap_or_default())
            .placeholder({
                // Show the list of existing groups as a placeholder hint
                // so users naturally reuse labels instead of creating
                // near-duplicates ("Team A" vs "team a"). Falls back
                // to a static prompt when no groups exist yet.
                let existing = get_server_groups();
                if existing.is_empty() {
                    i18n_servers(cx, "group_placeholder")
                } else {
                    format!("{}: {}", i18n_servers(cx, "group_existing_hint"), existing.join(" / ")).into()
                }
            })
            .tab_index(0),
    ]
}

/// The TLS tab.
fn tls_fields(redis_server: &RedisServer, cx: &App) -> Vec<ZedisFormField> {
    vec![
        // tab tls
        ZedisFormField::new("tls", i18n_common(cx, "tls"))
            .default_value(redis_server.tls.unwrap_or(false).to_string())
            .placeholder(i18n_common(cx, "tls_check_label"))
            .tab_index(1)
            .field_type(ZedisFormFieldType::Checkbox),
        ZedisFormField::new("insecure", i18n_common(cx, "insecure_tls"))
            .default_value(redis_server.insecure.unwrap_or(false).to_string())
            .placeholder(i18n_common(cx, "insecure_tls_check_label"))
            .enabled_when_checked("tls")
            .tab_index(1)
            .field_type(ZedisFormFieldType::Checkbox),
        ZedisFormField::new("tls_server_name", i18n_common(cx, "tls_server_name"))
            .default_value(redis_server.tls_server_name.clone().unwrap_or_default())
            .placeholder(i18n_common(cx, "tls_server_name_placeholder"))
            .enabled_when_checked("tls")
            .tab_index(1),
        ZedisFormField::new("client_cert", i18n_common(cx, "client_cert"))
            .default_value(redis_server.client_cert.clone().unwrap_or_default())
            .placeholder(i18n_common(cx, "client_cert_placeholder"))
            .enabled_when_checked("tls")
            .tab_index(1)
            .field_type(ZedisFormFieldType::AutoGrow(2, 100)),
        ZedisFormField::new("client_key", i18n_common(cx, "client_key"))
            .default_value(redis_server.client_key.clone().unwrap_or_default())
            .placeholder(i18n_common(cx, "client_key_placeholder"))
            .enabled_when_checked("tls")
            .tab_index(1)
            .field_type(ZedisFormFieldType::AutoGrow(2, 100)),
        ZedisFormField::new("client_key_passphrase", i18n_common(cx, "client_key_passphrase"))
            .default_value(redis_server.client_key_passphrase.clone().unwrap_or_default())
            .placeholder(i18n_common(cx, "client_key_passphrase_placeholder"))
            .visible_when_filled("client_key")
            .enabled_when_checked("tls")
            .tab_index(1)
            .mask(),
        ZedisFormField::new("root_cert", i18n_common(cx, "root_cert"))
            .default_value(redis_server.root_cert.clone().unwrap_or_default())
            .placeholder(i18n_common(cx, "root_cert_placeholder"))
            .enabled_when_checked("tls")
            .tab_index(1)
            .field_type(ZedisFormFieldType::AutoGrow(2, 100)),
    ]
}

/// The SSH tunnel tab.
fn ssh_fields(redis_server: &RedisServer, cx: &App) -> Vec<ZedisFormField> {
    let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
    let validate_jump = move |s: &str| {
        let Err(err) = validate_ssh_jump(s) else {
            return None;
        };
        let msg = match err {
            SshJumpValidationError::EmptyHop => t!("servers.ssh_jump_empty_hop", locale = &locale).to_string(),
            SshJumpValidationError::TooManyHops { count, max } => t!(
                "servers.ssh_jump_too_many_hops",
                count = count,
                max = max,
                locale = &locale
            )
            .to_string(),
            SshJumpValidationError::InvalidHop(hop) => {
                t!("servers.ssh_jump_invalid_hop", hop = hop, locale = &locale).to_string()
            }
        };
        Some(msg.into())
    };
    vec![
        // tab ssh tunnel
        ZedisFormField::new("ssh_tunnel", i18n_servers(cx, "ssh_tunnel"))
            .default_value(redis_server.ssh_tunnel.unwrap_or(false).to_string())
            .placeholder(i18n_servers(cx, "ssh_tunnel_check_label"))
            .tab_index(2)
            .field_type(ZedisFormFieldType::Checkbox),
        ZedisFormField::new("ssh_addr", i18n_servers(cx, "ssh_addr"))
            .default_value(redis_server.ssh_addr.clone().unwrap_or_default())
            .placeholder(i18n_servers(cx, "ssh_addr_placeholder"))
            .enabled_when_checked("ssh_tunnel")
            .required()
            .tab_index(2),
        ZedisFormField::new("ssh_jump", i18n_servers(cx, "ssh_jump"))
            .default_value(redis_server.ssh_jump.clone().unwrap_or_default())
            .placeholder(i18n_servers(cx, "ssh_jump_placeholder"))
            .enabled_when_checked("ssh_tunnel")
            .validate(validate_jump)
            .tab_index(2),
        ZedisFormField::new("ssh_username", i18n_servers(cx, "ssh_username"))
            .default_value(redis_server.ssh_username.clone().unwrap_or_default())
            .placeholder(i18n_servers(cx, "ssh_username_placeholder"))
            .enabled_when_checked("ssh_tunnel")
            .tab_index(2),
        ZedisFormField::new("ssh_password", i18n_servers(cx, "ssh_password"))
            .default_value(redis_server.ssh_password.clone().unwrap_or_default())
            .placeholder(i18n_servers(cx, "ssh_password_placeholder"))
            .enabled_when_checked("ssh_tunnel")
            .mask()
            .tab_index(2),
        ZedisFormField::new("ssh_key", i18n_servers(cx, "ssh_key"))
            .default_value(redis_server.ssh_key.clone().unwrap_or_default())
            .placeholder(i18n_servers(cx, "ssh_key_placeholder"))
            .enabled_when_checked("ssh_tunnel")
            .tab_index(2)
            .field_type(ZedisFormFieldType::AutoGrow(2, 100)),
        ZedisFormField::new("ssh_key_passphrase", i18n_servers(cx, "ssh_key_passphrase"))
            .default_value(redis_server.ssh_key_passphrase.clone().unwrap_or_default())
            .placeholder(i18n_servers(cx, "ssh_key_passphrase_placeholder"))
            .mask()
            // Meaningless without a key: appears as soon as the key field
            // is filled, and is dropped from submission when it is not.
            .visible_when_filled("ssh_key")
            .enabled_when_checked("ssh_tunnel")
            .tab_index(2),
    ]
}

/// The Advanced tab's second run: the databases, timeouts, reading from replicas.
fn connection_fields(redis_server: &RedisServer, cx: &App) -> Vec<ZedisFormField> {
    let invalid_int_msg = i18n_servers(cx, "positive_integer_invalid");
    let db_msg = invalid_int_msg.clone();
    let conn_msg = invalid_int_msg.clone();
    let resp_msg = invalid_int_msg;
    vec![
        // tab advanced (the server type and what follows it are defined
        // above, next to each other)
        ZedisFormField::new("databases", i18n_servers(cx, "databases"))
            .default_value(redis_server.databases.map(|n| n.to_string()).unwrap_or_default())
            .placeholder(i18n_servers(cx, "databases_placeholder"))
            .validate(move |s| validate_optional_positive_int::<usize>(s, &db_msg))
            .tab_index(3),
        ZedisFormField::new("connection_timeout", i18n_servers(cx, "connection_timeout"))
            .default_value(
                redis_server
                    .connection_timeout
                    .map(|n| n.to_string())
                    .unwrap_or_default(),
            )
            .placeholder(i18n_servers(cx, "connection_timeout_placeholder"))
            .validate(move |s| validate_optional_positive_int::<u64>(s, &conn_msg))
            .tab_index(3),
        ZedisFormField::new("response_timeout", i18n_servers(cx, "response_timeout"))
            .default_value(redis_server.response_timeout.map(|n| n.to_string()).unwrap_or_default())
            .placeholder(i18n_servers(cx, "response_timeout_placeholder"))
            .validate(move |s| validate_optional_positive_int::<u64>(s, &resp_msg))
            .tab_index(3),
        ZedisFormField::new("resp3", i18n_servers(cx, "protocol"))
            .default_value(redis_server.resp3_form_index().to_string())
            .options(vec![SharedString::from("RESP2"), SharedString::from("RESP3")])
            .tab_index(3)
            .field_type(ZedisFormFieldType::RadioGroup),
        ZedisFormField::new("cluster_read_replicas", i18n_servers(cx, "cluster_read_replicas"))
            .default_value(redis_server.cluster_read_replicas.unwrap_or(false).to_string())
            .placeholder(i18n_servers(cx, "cluster_read_replicas_check_label"))
            .tab_index(3)
            .field_type(ZedisFormFieldType::Checkbox),
    ]
}

/// The Safety tab: the environment, the writes it allows, confirmations.
fn safety_fields(redis_server: &RedisServer, cx: &App) -> Vec<ZedisFormField> {
    vec![
        // —— Safety tab: the tag first, because the writes choice below
        // follows it ——
        // Single "Environment" preset (None/Dev/UAT/Prod) drives the
        // display tag, chip color, the high-risk (PROD) escalation and the
        // default write lock. The option index maps straight onto
        // TAG_COLOR_PRESETS, so the stored `tag_color` key stays the
        // source of truth and `from_form_data` derives the label from it.
        ZedisFormField::new("tag_color", i18n_servers(cx, "tag"))
            .default_value(tag_color_index(redis_server.tag_color.as_deref()).to_string())
            .options(
                TAG_ENV_LABELS
                    .iter()
                    .map(|s| SharedString::from(*s))
                    .collect::<Vec<SharedString>>(),
            )
            .tab_index(4)
            .field_type(ZedisFormFieldType::RadioGroup),
        // One axis for how much the app lets you write — follow the tag,
        // allowed, locked, read-only — over the two stored fields
        // (`write_lock`, `readonly`), which used to be two controls of
        // overlapping meaning that could both be set (ADR 14). A radio
        // rather than boxes because the default *follows the tag*, which a
        // box could not say: it would freeze the answer at the moment the
        // form opened, before the tag was picked.
        ZedisFormField::new("writes", i18n_servers(cx, "writes"))
            .default_value(writes_index(redis_server.readonly, redis_server.write_lock).to_string())
            // In `writes_index` order.
            .options(vec![
                i18n_servers(cx, "writes_follow_tag"),
                i18n_servers(cx, "writes_allowed"),
                i18n_servers(cx, "writes_locked"),
                i18n_servers(cx, "writes_readonly"),
            ])
            // Four phrases: one per line, or they wrap into two rows
            // that read as two separate choices.
            .stacked()
            .tab_index(4)
            .field_type(ZedisFormFieldType::RadioGroup),
        ZedisFormField::new("require_confirm_writes", i18n_servers(cx, "require_confirm_writes"))
            .default_value(redis_server.require_confirm_writes.unwrap_or(false).to_string())
            .placeholder(i18n_servers(cx, "require_confirm_writes_check_label"))
            .tab_index(4)
            .field_type(ZedisFormFieldType::Checkbox),
        ZedisFormField::new("alerts_enabled", i18n_servers(cx, "alerts_enabled"))
            .default_value(
                if redis_server.id.is_empty() {
                    redis_server.alerts_enabled.unwrap_or(false)
                } else {
                    get_alert_rules_manager().is_enabled(&redis_server.id, redis_server.alerts_enabled)
                }
                .to_string(),
            )
            .placeholder(i18n_servers(cx, "alerts_enabled_check_label"))
            .tab_index(4)
            .field_type(ZedisFormFieldType::Checkbox),
    ]
}

/// The Keys tab: how this server's tree scans and draws its keys.
fn key_tree_fields(redis_server: &RedisServer, cx: &App) -> Vec<ZedisFormField> {
    let invalid_int_msg = i18n_servers(cx, "positive_integer_invalid");
    let scan_msg = invalid_int_msg.clone();
    let depth_msg = invalid_int_msg.clone();
    let expand_msg = invalid_int_msg;
    vec![
        // —— Keys tab: key-tree / SCAN behaviour (per-server overrides) ——
        ZedisFormField::new("key_separator", i18n_servers(cx, "key_separator"))
            .default_value(redis_server.key_separator.clone().unwrap_or_default())
            .placeholder(i18n_servers(cx, "key_separator_placeholder"))
            .tab_index(5),
        ZedisFormField::new("key_scan_count", i18n_servers(cx, "key_scan_count"))
            .default_value(redis_server.key_scan_count.map(|n| n.to_string()).unwrap_or_default())
            .placeholder(i18n_servers(cx, "key_scan_count_placeholder"))
            .validate(move |s| validate_optional_positive_int::<usize>(s, &scan_msg))
            .tab_index(5),
        ZedisFormField::new("max_key_tree_depth", i18n_servers(cx, "max_key_tree_depth"))
            .default_value(
                redis_server
                    .max_key_tree_depth
                    .map(|n| n.to_string())
                    .unwrap_or_default(),
            )
            .placeholder(i18n_servers(cx, "max_key_tree_depth_placeholder"))
            .validate(move |s| validate_optional_positive_int::<usize>(s, &depth_msg))
            .tab_index(5),
        ZedisFormField::new("auto_expand_threshold", i18n_servers(cx, "auto_expand_threshold"))
            .default_value(
                redis_server
                    .auto_expand_threshold
                    .map(|n| n.to_string())
                    .unwrap_or_default(),
            )
            .placeholder(i18n_servers(cx, "auto_expand_threshold_placeholder"))
            .validate(move |s| validate_optional_positive_int::<usize>(s, &expand_msg))
            .tab_index(5),
        ZedisFormField::new("show_key_tree_ttl", i18n_servers(cx, "show_key_tree_ttl"))
            .default_value(redis_server.show_key_tree_ttl_form_index().to_string())
            .options(vec![
                i18n_servers(cx, "show_key_tree_ttl_default"),
                i18n_servers(cx, "show_key_tree_ttl_show"),
                i18n_servers(cx, "show_key_tree_ttl_hide"),
            ])
            .tab_index(5)
            .field_type(ZedisFormFieldType::RadioGroup),
    ]
}

/// Who an entry is for: a question for a bridge, which has accounts.
#[cfg(not(target_family = "wasm"))]
fn sharing_fields(_redis_server: &RedisServer, _is_new: bool, _cx: &App) -> Vec<ZedisFormField> {
    Vec::new()
}

/// Only a bridge has accounts, so only the browser's form asks who an entry
/// is for. Unticked — the default for a new entry, because an entry carries
/// credentials — it is private to whoever is signed in; the bridge, not this
/// form, decides whose name that is (ADR 9).
#[cfg(target_family = "wasm")]
fn sharing_fields(redis_server: &RedisServer, is_new: bool, cx: &App) -> Vec<ZedisFormField> {
    let shared = !is_new && redis_server.owner.is_none();
    vec![
        ZedisFormField::new("shared", i18n_servers(cx, "shared"))
            .default_value(shared.to_string())
            .placeholder(i18n_servers(cx, "shared_check_label"))
            .tab_index(0)
            .field_type(ZedisFormFieldType::Checkbox),
    ]
}

/// The names of the masters the Sentinel at the form's address watches:
/// one goes straight into the field, several are offered as buttons under
/// the form, none or an error is a notice.
fn fetch_master_names(
    form: &mut zedis_ui::ZedisForm,
    candidates: gpui::Entity<Vec<SharedString>>,
    locale: String,
    cx: &mut gpui::Context<zedis_ui::ZedisForm>,
) {
    let host = form.get_field_value("host", cx).to_string();
    let port: u16 = form.get_field_value("port", cx).parse().unwrap_or(26379);
    let pw = form.get_field_value("password", cx).to_string();
    let password = if pw.is_empty() { None } else { Some(pw) };
    let uname = form.get_field_value("username", cx).to_string();
    let username = if uname.is_empty() { None } else { Some(uname) };
    let server = RedisServer {
        host,
        port,
        password,
        username,
        ..Default::default()
    };
    cx.spawn(async move |form_entity, cx| {
        let result: Result<Vec<String>, Error> = sentinel_master_names(&server).await.map_err(Error::from);
        let _ = form_entity.update(cx, |form, cx| match result {
            Ok(names) if names.len() == 1 => {
                form.schedule_field_update("master_name".into(), names[0].clone().into());
                candidates.update(cx, |v, _| v.clear());
                cx.notify();
            }
            Ok(names) if names.len() > 1 => {
                candidates.update(cx, |v, _| {
                    *v = names.into_iter().map(Into::into).collect();
                });
                cx.notify();
            }
            Ok(_) => {
                let msg = t!("servers.fetch_master_names_empty", locale = &locale);
                cx.update_global::<ZedisGlobalStore, ()>(|store, cx| {
                    store.update(cx, |_state, cx| {
                        cx.emit(GlobalEvent::Notification(NotificationAction::new_error(msg.into())));
                    });
                });
            }
            Err(e) => {
                let msg = t!(
                    "servers.test_connection_failed",
                    error = e.to_string(),
                    locale = &locale
                );
                cx.update_global::<ZedisGlobalStore, ()>(|store, cx| {
                    store.update(cx, |_state, cx| {
                        cx.emit(GlobalEvent::Notification(NotificationAction::new_error(msg.into())));
                    });
                });
            }
        });
    })
    .detach();
}

#[cfg(not(target_family = "wasm"))]
fn form_foot_actions(
    server_id: &str,
    test_task: &gpui::Entity<Option<gpui::Task<()>>>,
    cx: &mut Context<zedis_ui::ZedisForm>,
) -> Vec<gpui::AnyElement> {
    let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
    let test_label = i18n_servers(cx, "test_connection");
    let diagnose_label = i18n_servers(cx, "diagnose_connection");
    vec![
        test_connection_button(test_label, locale, test_task, cx),
        diagnose_button(diagnose_label, server_id.to_string(), cx),
    ]
}

#[cfg(target_family = "wasm")]
fn form_foot_actions(
    server_id: &str,
    _test_task: &gpui::Entity<Option<gpui::Task<()>>>,
    cx: &mut Context<zedis_ui::ZedisForm>,
) -> Vec<gpui::AnyElement> {
    let diagnose_label = i18n_servers(cx, "diagnose_connection");
    vec![diagnose_button(diagnose_label, server_id.to_string(), cx)]
}

/// Test: dial the server as the form describes it, and say how it went.
#[cfg(not(target_family = "wasm"))]
fn test_connection_button(
    test_label: SharedString,
    locale: String,
    test_task: &gpui::Entity<Option<gpui::Task<()>>>,
    cx: &mut Context<zedis_ui::ZedisForm>,
) -> gpui::AnyElement {
    let is_testing = test_task.read(cx).is_some();
    let test_task_click = test_task.clone();
    Button::new("test-connection")
        .icon(Icon::new(IconName::Zap))
        .loading(is_testing)
        .label(test_label)
        .on_click(cx.listener(move |form, _, window, cx| {
            if test_task_click.read(cx).is_some() {
                return;
            }
            let Some(values) = form.try_get_values_with_focus(window, cx) else {
                return;
            };
            let values: indexmap::IndexMap<String, String> =
                values.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
            let server = RedisServer::from_form_data("", &values);
            let locale = locale.clone();
            let task_slot = test_task_click.clone();
            let task_slot_done = test_task_click.clone();
            let task = cx.spawn(async move |handle, cx| {
                let result: Result<(), Error> = test_connection(&server).await.map_err(Error::from);
                let _ = handle.update(cx, |_, cx| {
                    task_slot_done.update(cx, |slot, _| {
                        *slot = None;
                    });
                    let notification = match result {
                        Ok(()) => {
                            let msg = t!("servers.test_connection_success", locale = &locale);
                            NotificationAction::new_success(msg.into())
                        }
                        Err(e) => {
                            let msg = t!(
                                "servers.test_connection_failed",
                                error = e.to_string(),
                                locale = &locale
                            );
                            NotificationAction::new_error(msg.into())
                        }
                    };
                    cx.update_global::<ZedisGlobalStore, ()>(|store, cx| {
                        store.update(cx, |_state, cx| {
                            cx.emit(GlobalEvent::Notification(notification));
                        });
                    });
                    cx.notify();
                });
            });
            task_slot.update(cx, |slot, _| {
                *slot = Some(task);
            });
            cx.notify();
        }))
        .into_any_element()
}

/// Diagnose: the connection's stages, one by one, for the form's values.
fn diagnose_button(
    diagnose_label: SharedString,
    server_id: String,
    cx: &mut Context<zedis_ui::ZedisForm>,
) -> gpui::AnyElement {
    Button::new("diagnose-connection")
        .label(diagnose_label)
        .on_click(cx.listener(move |form, _, window, cx| {
            let Some(values) = form.try_get_values_with_focus(window, cx) else {
                return;
            };
            let values: indexmap::IndexMap<String, String> =
                values.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
            let server = RedisServer::from_form_data(&server_id, &values);
            open_connection_diagnostics(server, window, cx);
        }))
        .into_any_element()
}

#[cfg(test)]
mod tests;
