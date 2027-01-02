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

//! Server import dialog: paste JSON / URI / share token / file path, drag-and-drop
//! or choose a `.json` / `.ano` / `.yaml` / `.yml` / `.zip` export file, and
//! (when signed into `zedis-bridge`) choose whether imported entries are shared
//! across accounts.

use super::*;
use crate::connection::{decode_import_bytes, extract_import_text_from_zip, signed_in_to_bridge};
use crate::helpers::{
    PickFailure, PickedFile, decrypt_share, has_file_dialogs, is_share_token, opens_files, resolve_path,
};
use crate::states::{ZedisGlobalStore, account_is_read_only, dialog_button_props, i18n_common, i18n_servers};
use crate::views::open_file;
use gpui::{App, Entity, ExternalPaths, SharedString, Subscription, Window, px};
use gpui_kit::assets::IconName;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::label::Label;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{ActiveTheme, Sizable, WindowExt, button::Button, h_flex, v_flex};
use rust_i18n::t;
use std::mem::take;
use zedis_ui::ZedisDialog;

/// File picker button ID in the import dialog.
pub(super) const IMPORT_CHOOSE_FILE_ID: &str = "servers-import-choose-file";
/// Bridge-only "Share with all accounts" checkbox ID in the import dialog.
pub(super) const IMPORT_SHARED_CHECKBOX_ID: &str = "servers-import-shared";

/// Largest file the import dialog reads from a path, drop, or file picker (5 MiB).
const MAX_IMPORT_FILE_BYTES: u64 = 5 * 1024 * 1024;

/// Supported export file extensions for path resolution, drag-and-drop, and file picker.
const IMPORT_FILE_EXTENSIONS: [&str; 5] = ["json", "ano", "yaml", "yml", "zip"];

#[cfg(test)]
thread_local! {
    static PRETEND_BRIDGE_SIGNED_IN: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

fn can_share_imported_servers() -> bool {
    #[cfg(test)]
    if let Some(signed_in) = PRETEND_BRIDGE_SIGNED_IN.with(std::cell::Cell::get) {
        return signed_in && !account_is_read_only();
    }
    signed_in_to_bridge() && !account_is_read_only()
}

/// Failure resolving a pasted, dropped, or picked import file (distinct from syntax errors).
#[derive(Debug, PartialEq)]
pub(super) enum ImportFileError {
    /// The file exists but exceeds [`MAX_IMPORT_FILE_BYTES`].
    TooLarge,
    /// The file exists but couldn't be read (detail = io error).
    ReadFailed(String),
    /// Decoding the file's bytes (UTF-8 or ZIP extraction) failed.
    Import(ImportError),
}

fn is_zip_extension(ext: &str) -> bool {
    ext.eq_ignore_ascii_case("zip")
}

fn looks_like_zip_bytes(bytes: &[u8]) -> bool {
    bytes.starts_with(b"PK\x03\x04") || bytes.starts_with(b"PK\x05\x06")
}

fn decode_picked_or_read_bytes(ext: &str, bytes: &[u8]) -> Result<String, ImportFileError> {
    if is_zip_extension(ext) && !looks_like_zip_bytes(bytes) {
        return extract_import_text_from_zip(bytes).map_err(ImportFileError::Import);
    }
    decode_import_bytes(bytes).map_err(ImportFileError::Import)
}

/// If `raw` (trimmed) is a single-line path to an existing supported export file
/// within the size cap, read and decode its contents (supporting `.zip` archives);
/// otherwise return `raw` unchanged so it is parsed as literal config text or URI.
pub(super) fn resolve_import_input(raw: &str) -> Result<String, ImportFileError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\n') {
        return Ok(raw.to_string());
    }
    let ext = std::path::Path::new(trimmed)
        .extension()
        .and_then(|e| e.to_str())
        .filter(|ext| {
            IMPORT_FILE_EXTENSIONS
                .iter()
                .any(|allowed| ext.eq_ignore_ascii_case(allowed))
        });
    let Some(ext) = ext else {
        return Ok(raw.to_string());
    };
    let path = resolve_path(trimmed);
    match std::fs::metadata(&path) {
        Ok(meta) if meta.is_file() => {
            if meta.len() > MAX_IMPORT_FILE_BYTES {
                return Err(ImportFileError::TooLarge);
            }
            let bytes = std::fs::read(&path).map_err(|e| ImportFileError::ReadFailed(e.to_string()))?;
            decode_picked_or_read_bytes(ext, &bytes)
        }
        _ => Ok(raw.to_string()),
    }
}

/// Localize an [`ImportFileError`] for the import dialog.
fn import_file_error_message(cx: &App, err: &ImportFileError) -> SharedString {
    match err {
        ImportFileError::TooLarge => format!(
            "{} (≤ {} MiB)",
            i18n_servers(cx, "import_file_too_large"),
            MAX_IMPORT_FILE_BYTES / 1024 / 1024
        )
        .into(),
        ImportFileError::ReadFailed(e) => format!("{}: {e}", i18n_servers(cx, "import_file_read_failed")).into(),
        ImportFileError::Import(err) => import_error_message(cx, err),
    }
}

/// Localize an [`ImportError`] for the import dialog and quick-connect bar.
pub(super) fn import_error_message(cx: &App, err: &ImportError) -> SharedString {
    match err {
        ImportError::InvalidJson(d) => format!("{}: {d}", i18n_servers(cx, "import_err_invalid_json")).into(),
        ImportError::InvalidUri(d) => format!("{}: {d}", i18n_servers(cx, "import_err_invalid_uri")).into(),
        ImportError::UnsupportedScheme(s) => {
            format!("{} {s}", i18n_servers(cx, "import_err_unsupported_scheme")).into()
        }
        ImportError::MissingName => i18n_servers(cx, "import_err_missing_name"),
        ImportError::MissingHost => i18n_servers(cx, "import_err_missing_host"),
        ImportError::InvalidPort => i18n_servers(cx, "import_err_invalid_port"),
        ImportError::EmptyRedisInsight => i18n_servers(cx, "import_err_empty_insight"),
        ImportError::NotUtf8 => i18n_servers(cx, "import_file_not_utf8"),
        ImportError::InvalidZip(d) => format!("{}: {d}", i18n_servers(cx, "import_err_invalid_zip")).into(),
        ImportError::EmptyZip => i18n_servers(cx, "import_err_empty_zip"),
        ImportError::ZipTooLarge => i18n_servers(cx, "import_err_zip_too_large"),
    }
}

/// Body of the server import dialog, hoisted into its own view so input changes
/// reveal the share-token passphrase row and manage file-picker / share-option state.
struct ImportServersBody {
    json_state: Entity<TextareaState>,
    pass_state: Entity<InputState>,
    import_as_shared: bool,
    can_share: bool,
    should_focus: bool,
    _subscriptions: Vec<Subscription>,
}

impl ImportServersBody {
    fn new(
        json_state: Entity<TextareaState>,
        pass_state: Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let sub = cx.subscribe_in(&json_state, window, |_this, state, event, window, cx| {
            if matches!(event, InputEvent::Change) {
                let value = state.read(cx).value().to_string();
                match resolve_import_input(&value) {
                    Ok(content) if content != value => {
                        state.update(cx, |s, cx| s.set_value(SharedString::from(content), window, cx));
                    }
                    Ok(_) => {}
                    Err(e) => {
                        window.push_notification(
                            Notification::error(SharedString::from(format!(
                                "{}: {}",
                                i18n_servers(cx, "import_error_prefix"),
                                import_file_error_message(cx, &e)
                            ))),
                            cx,
                        );
                    }
                }
            }
            cx.notify();
        });
        Self {
            json_state,
            pass_state,
            import_as_shared: false,
            can_share: can_share_imported_servers(),
            should_focus: true,
            _subscriptions: vec![sub],
        }
    }

    fn choose_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let accept = IMPORT_FILE_EXTENSIONS.map(|ext| format!(".{ext}")).join(",");
        let picked = open_file(cx, &accept, MAX_IMPORT_FILE_BYTES);
        cx.spawn_in(window, async move |this, cx| {
            let Some(picked) = picked.await else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.apply_picked_file(picked, window, cx);
            });
        })
        .detach();
    }

    fn apply_picked_file(
        &mut self,
        picked: Result<PickedFile, PickFailure>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let loaded = picked
            .map_err(|failure| match failure {
                PickFailure::TooLarge { .. } => ImportFileError::TooLarge,
                PickFailure::Unreadable(e) => ImportFileError::ReadFailed(e),
            })
            .and_then(|file| {
                let ext = std::path::Path::new(&file.name)
                    .extension()
                    .and_then(|e| e.to_str())
                    .filter(|e| {
                        IMPORT_FILE_EXTENSIONS
                            .iter()
                            .any(|allowed| e.eq_ignore_ascii_case(allowed))
                    });
                let Some(ext) = ext else {
                    return Ok(None);
                };
                decode_picked_or_read_bytes(ext, &file.bytes).map(Some)
            });
        match loaded {
            Ok(Some(text)) => {
                self.json_state
                    .update(cx, |state, cx| state.set_value(SharedString::from(text), window, cx));
            }
            Ok(None) => {
                window.push_notification(Notification::warning(i18n_servers(cx, "import_drop_unsupported")), cx);
            }
            Err(e) => {
                window.push_notification(
                    Notification::error(SharedString::from(format!(
                        "{}: {}",
                        i18n_servers(cx, "import_error_prefix"),
                        import_file_error_message(cx, &e)
                    ))),
                    cx,
                );
            }
        }
    }
}

impl Render for ImportServersBody {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if take(&mut self.should_focus) {
            self.json_state.update(cx, |state, cx| state.focus(window, cx));
        }
        let needs_pass = is_share_token(self.json_state.read(cx).value().as_ref());
        let muted = cx.theme().muted_foreground;
        let hint_color = cx.theme().yellow;
        let drop_state = self.json_state.clone();
        v_flex()
            .gap_2()
            .w_full()
            .on_drop::<ExternalPaths>(move |dropped, window, cx| {
                let Some(path) = dropped.paths().first() else {
                    return;
                };
                let path_str = path.to_string_lossy().to_string();
                match resolve_import_input(&path_str) {
                    Ok(content) if content != path_str => {
                        drop_state.update(cx, |s, cx| s.set_value(SharedString::from(content), window, cx));
                    }
                    Ok(_) => {
                        window
                            .push_notification(Notification::warning(i18n_servers(cx, "import_drop_unsupported")), cx);
                    }
                    Err(e) => {
                        window.push_notification(
                            Notification::error(SharedString::from(format!(
                                "{}: {}",
                                i18n_servers(cx, "import_error_prefix"),
                                import_file_error_message(cx, &e)
                            ))),
                            cx,
                        );
                    }
                }
            })
            .child(
                Label::new(i18n_servers(
                    cx,
                    if has_file_dialogs() {
                        "import_hint"
                    } else {
                        "import_hint_web"
                    },
                ))
                .text_xs()
                .text_color(muted)
                .whitespace_normal(),
            )
            .when(opens_files(), |this| {
                this.child(
                    h_flex().child(
                        Button::new(IMPORT_CHOOSE_FILE_ID)
                            .small()
                            .outline()
                            .icon(IconName::FolderOpen)
                            .label(i18n_servers(cx, "import_choose_file"))
                            .on_click(cx.listener(|this, _, window, cx| this.choose_file(window, cx))),
                    ),
                )
            })
            .child(Textarea::new(&self.json_state).appearance(true))
            .when(needs_pass, |this| {
                this.child(
                    Label::new(i18n_servers(cx, "import_passphrase_hint"))
                        .text_xs()
                        .text_color(hint_color)
                        .whitespace_normal(),
                )
                .child(Input::new(&self.pass_state).appearance(true).mask_toggle())
            })
            .when(self.can_share, |this| {
                this.child(
                    Checkbox::new(IMPORT_SHARED_CHECKBOX_ID)
                        .checked(self.import_as_shared)
                        .label(i18n_servers(cx, "import_as_shared"))
                        .on_click(cx.listener(|this, checked: &bool, _window, cx| {
                            this.import_as_shared = *checked;
                            cx.notify();
                        })),
                )
            })
    }
}

impl ZedisServers {
    /// Show the import dialog: paste JSON, Redis URI, share token, or export path;
    /// choose or drop a `.json` / `.ano` / `.yaml` / `.yml` / `.zip` file.
    pub(super) fn import_server_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if account_is_read_only() {
            return;
        }
        let json_state = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(6, 16)
                .placeholder(i18n_servers(cx, "import_placeholder"))
        });
        let pass_state = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder(i18n_servers(cx, "import_passphrase_placeholder"))
        });
        let body_view = cx.new(|cx| ImportServersBody::new(json_state.clone(), pass_state.clone(), window, cx));
        let bad_json_label = i18n_servers(cx, "import_error_prefix");
        let submit_json = json_state.clone();
        let submit_pass = pass_state;
        let submit_body = body_view.clone();

        ZedisDialog::new(i18n_servers(cx, "import_title"))
            .w(px(620.))
            .ok_text(i18n_servers(cx, "import_submit"))
            .cancel_text(i18n_common(cx, "cancel"))
            .button_props(
                dialog_button_props(cx)
                    .ok_text(i18n_servers(cx, "import_submit"))
                    .cancel_text(i18n_common(cx, "cancel")),
            )
            .child(move || body_view.clone())
            .on_ok(move |_, window, cx| {
                let raw = submit_json.read(cx).value().to_string();
                let value = match resolve_import_input(&raw) {
                    Ok(content) => content,
                    Err(e) => {
                        window.push_notification(
                            Notification::error(SharedString::from(format!(
                                "{bad_json_label}: {}",
                                import_file_error_message(cx, &e)
                            ))),
                            cx,
                        );
                        return false;
                    }
                };
                let value = if is_share_token(&value) {
                    match decrypt_share(&value, submit_pass.read(cx).value().as_ref()) {
                        Ok(json) => json,
                        Err(_) => {
                            window.push_notification(Notification::error(i18n_servers(cx, "share_decrypt_failed")), cx);
                            return false;
                        }
                    }
                } else {
                    value
                };
                let share_with_all = submit_body.read(cx).import_as_shared;
                match RedisServer::from_import_multi(&value) {
                    Ok(mut servers) => {
                        if can_share_imported_servers() {
                            let owner = if share_with_all {
                                RedisServer::OWNER_SHARED
                            } else {
                                RedisServer::OWNER_SELF
                            };
                            for server in &mut servers {
                                server.owner = Some(owner.to_string());
                            }
                        }
                        let count = servers.len();
                        cx.update_global::<ZedisGlobalStore, ()>(|store, cx| {
                            store.update(cx, |state, cx| state.upsert_servers(servers, cx));
                        });
                        if count > 1 {
                            let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
                            window.push_notification(
                                Notification::info(SharedString::from(
                                    t!("servers.import_multi_done", count = count, locale = locale).to_string(),
                                )),
                                cx,
                            );
                        }
                        true
                    }
                    Err(e) => {
                        let detail = import_error_message(cx, &e);
                        window.push_notification(
                            Notification::error(SharedString::from(format!("{bad_json_label}: {detail}"))),
                            cx,
                        );
                        false
                    }
                }
            })
            .open(window, cx);
        json_state.update(cx, |state, cx| state.focus(window, cx));
    }
}

#[cfg(test)]
fn build_test_stored_zip(name: &str, data: &[u8]) -> Vec<u8> {
    let mut crc = flate2::Crc::new();
    crc.update(data);
    let crc_sum = crc.sum();
    let name_bytes = name.as_bytes();
    let size = data.len() as u32;
    let name_len = name_bytes.len() as u16;
    let mut out = Vec::new();
    out.extend_from_slice(b"PK\x03\x04");
    out.extend_from_slice(&20u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // stored
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&crc_sum.to_le_bytes());
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&name_len.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(name_bytes);
    out.extend_from_slice(data);

    let cd_offset = out.len() as u32;
    out.extend_from_slice(b"PK\x01\x02");
    out.extend_from_slice(&20u16.to_le_bytes());
    out.extend_from_slice(&20u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&crc_sum.to_le_bytes());
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&name_len.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(name_bytes);
    let cd_size = out.len() as u32 - cd_offset;

    out.extend_from_slice(b"PK\x05\x06");
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

#[cfg(test)]
mod path_import_tests {
    use super::{ImportFileError, build_test_stored_zip, resolve_import_input};
    use crate::connection::{ImportError, RedisServer};

    #[test]
    fn literal_text_is_passed_through_untouched() {
        let json = "{\n  \"name\": \"x\"\n}";
        assert_eq!(resolve_import_input(json).expect("multiline"), json);
        let uri = "redis://h:6379";
        assert_eq!(resolve_import_input(uri).expect("uri"), uri);
        let missing = "/no/such/zedis-import-9d3f.json";
        assert_eq!(resolve_import_input(missing).expect("missing"), missing);
        let non_json = "/etc/hosts";
        assert_eq!(resolve_import_input(non_json).expect("non-json"), non_json);
    }

    #[test]
    fn resolves_tinyrdm_zip_path_and_rejects_corrupt_zip_path() {
        let dir = std::env::temp_dir().join(format!("zedis-import-path-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create temp dir");

        let zip_path = dir.join("tinyrdm-export.zip");
        let yaml = "- name: zipped-cache\n  addr: 10.1.2.3\n  port: 6379\n";
        std::fs::write(&zip_path, build_test_stored_zip("connections.yaml", yaml.as_bytes())).expect("write zip");

        let decoded = resolve_import_input(&zip_path.to_string_lossy()).expect("resolve zip path");
        assert_eq!(decoded, yaml);
        let servers = RedisServer::from_import_multi(&decoded).expect("parse extracted yaml");
        assert_eq!(servers.len(), 1);
        assert_eq!(servers[0].name, "zipped-cache");
        assert_eq!(servers[0].host, "10.1.2.3");

        let bad_zip_path = dir.join("broken.zip");
        std::fs::write(&bad_zip_path, b"not-a-zip").expect("write broken zip");
        let err = resolve_import_input(&bad_zip_path.to_string_lossy()).expect_err("reject non-zip");
        assert!(matches!(err, ImportFileError::Import(ImportError::InvalidZip(_))));

        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::{get_servers, set_servers_cache};
    use crate::helpers::encrypt_share;
    use crate::states::{GlobalEvent, pretend_account_read_only};
    use crate::test_support::{hold_the_server_list, init_ui};
    use gpui::{AnyWindowHandle, TestAppContext, size};
    use gpui_kit::component::Root;
    use gpui_kit::test::TestWindowExt;
    use std::cell::Cell;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    struct BridgePretendGuard {
        prev_bridge: Option<bool>,
    }

    impl BridgePretendGuard {
        fn new(signed_in: bool) -> Self {
            let prev_bridge = PRETEND_BRIDGE_SIGNED_IN.with(|slot| slot.replace(Some(signed_in)));
            Self { prev_bridge }
        }
    }

    impl Drop for BridgePretendGuard {
        fn drop(&mut self) {
            PRETEND_BRIDGE_SIGNED_IN.with(|slot| slot.set(self.prev_bridge));
            pretend_account_read_only(false);
        }
    }

    fn open_servers_window(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<ZedisServers>) {
        let mut servers = None;
        let handle: AnyWindowHandle = cx
            .open_window(size(px(1000.), px(820.)), |window, cx| {
                let view = cx.new(|cx| ZedisServers::new(window, cx));
                servers = Some(view.clone());
                Root::new(view, window, cx)
            })
            .into();
        let servers = servers.expect("window built ZedisServers");
        cx.run_until_parked();
        (handle, servers)
    }

    fn wait_for_server_list_update(cx: &mut TestAppContext, saved: &Rc<Cell<bool>>) {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            cx.run_until_parked();
            if saved.get() || Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(saved.get(), "server list update timed out");
    }

    #[gpui::test]
    fn import_dialog_choose_file_and_shared_checkbox_follow_bridge_permissions(cx: &mut TestAppContext) {
        init_ui(cx);

        // Desktop: Choose File button is visible (opens_files() is true), Shared checkbox is hidden.
        {
            let _guard = BridgePretendGuard::new(false);
            let (handle, servers) = open_servers_window(cx);
            cx.update_window(handle, |_, window, cx| {
                servers.update(cx, |s, cx| s.import_server_dialog(window, cx));
            })
            .expect("open import dialog on desktop");
            cx.run_until_parked();

            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                assert!(
                    window.try_find(IMPORT_CHOOSE_FILE_ID).is_some(),
                    "Choose File button should render when opens_files() is true"
                );
                assert!(
                    window.try_find(IMPORT_SHARED_CHECKBOX_ID).is_none(),
                    "Shared checkbox must be hidden on desktop"
                );
                window.click("zedis-dialog-cancel", cx);
            })
            .expect("check desktop import dialog");
            cx.run_until_parked();
        }

        // Bridge signed in + writable: Shared checkbox renders unchecked by default.
        {
            let _guard = BridgePretendGuard::new(true);
            pretend_account_read_only(false);
            let (handle, servers) = open_servers_window(cx);
            cx.update_window(handle, |_, window, cx| {
                servers.update(cx, |s, cx| s.import_server_dialog(window, cx));
            })
            .expect("open import dialog on bridge");
            cx.run_until_parked();

            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                assert!(window.try_find(IMPORT_CHOOSE_FILE_ID).is_some());
                assert!(
                    window.try_find(IMPORT_SHARED_CHECKBOX_ID).is_some(),
                    "Shared checkbox should render when signed into bridge and writable"
                );
            })
            .expect("check bridge import dialog");
        }

        // Bridge signed in + read-only: ImportServersBody built while read-only hides Shared checkbox.
        {
            let _guard = BridgePretendGuard::new(true);
            pretend_account_read_only(true);
            let handle: AnyWindowHandle = cx
                .open_window(size(px(800.), px(600.)), |window, cx| {
                    let json_state = cx.new(|cx| TextareaState::new(window, cx));
                    let pass_state = cx.new(|cx| InputState::new(window, cx));
                    let body = cx.new(|cx| ImportServersBody::new(json_state, pass_state, window, cx));
                    Root::new(body, window, cx)
                })
                .into();
            cx.run_until_parked();

            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                assert!(
                    window.try_find(IMPORT_SHARED_CHECKBOX_ID).is_none(),
                    "Shared checkbox must be hidden for read-only accounts"
                );
            })
            .expect("check read-only body");
        }
    }

    #[gpui::test]
    fn import_dialog_picks_zip_and_validates_before_saving_shared_servers(cx: &mut TestAppContext) {
        init_ui(cx);
        let _list = hold_the_server_list();
        set_servers_cache(Vec::new());
        let _guard = BridgePretendGuard::new(true);
        pretend_account_read_only(false);

        let (handle, _servers) = open_servers_window(cx);

        let json_state = cx
            .update_window(handle, |_, window, cx| {
                cx.new(|cx| TextareaState::new(window, cx).auto_grow(6, 16))
            })
            .expect("json state");
        let pass_state = cx
            .update_window(handle, |_, window, cx| {
                cx.new(|cx| InputState::new(window, cx).masked(true))
            })
            .expect("pass state");
        let body = cx
            .update_window(handle, |_, window, cx| {
                cx.new(|cx| ImportServersBody::new(json_state.clone(), pass_state.clone(), window, cx))
            })
            .expect("body");

        // Share token reveals the passphrase input inside ImportServersBody.
        let token = encrypt_share(r#"{"name":"tok","host":"10.0.0.1","port":6379}"#, "pw").expect("encrypt share");
        cx.update_window(handle, |_, window, cx| {
            json_state.update(cx, |s, cx| s.set_value(SharedString::from(token), window, cx));
            window.render_frame(cx);
        })
        .expect("set share token");
        cx.run_until_parked();
        assert!(body.read_with(cx, |b, cx| is_share_token(b.json_state.read(cx).value().as_ref())));

        // Picking a Tiny RDM .zip populates json_state with extracted YAML.
        let yaml =
            "- name: tiny-one\n  addr: 10.2.3.4\n  port: 6379\n- name: tiny-two\n  addr: 10.2.3.5\n  port: 6380\n";
        let zip_bytes = build_test_stored_zip("connections.yaml", yaml.as_bytes());

        cx.update_window(handle, |_, window, cx| {
            body.update(cx, |b, cx| {
                b.apply_picked_file(
                    Ok(PickedFile {
                        name: "connections.zip".to_string(),
                        bytes: zip_bytes,
                    }),
                    window,
                    cx,
                );
            });
        })
        .expect("apply picked zip");
        cx.run_until_parked();
        assert_eq!(json_state.read_with(cx, |s, _| s.value().to_string()), yaml);

        // Unsupported extension, oversized pick, and corrupt zip leave json_state untouched.
        cx.update_window(handle, |_, window, cx| {
            body.update(cx, |b, cx| {
                b.apply_picked_file(
                    Ok(PickedFile {
                        name: "notes.txt".to_string(),
                        bytes: b"ignored".to_vec(),
                    }),
                    window,
                    cx,
                );
                b.apply_picked_file(Err(PickFailure::TooLarge { size: 99_999_999 }), window, cx);
                b.apply_picked_file(
                    Ok(PickedFile {
                        name: "bad.zip".to_string(),
                        bytes: b"not-a-zip".to_vec(),
                    }),
                    window,
                    cx,
                );
            });
        })
        .expect("apply rejected picks");
        cx.run_until_parked();
        assert_eq!(json_state.read_with(cx, |s, _| s.value().to_string()), yaml);

        // Open the real import dialog, test validation keeps it open, then import as shared.
        let (dlg_handle, dlg_servers) = open_servers_window(cx);
        let saved = Rc::new(Cell::new(false));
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

        cx.update_window(dlg_handle, |_, window, cx| {
            dlg_servers.update(cx, |s, cx| s.import_server_dialog(window, cx));
        })
        .expect("open import dialog");
        cx.run_until_parked();

        // Empty submit fails validation and keeps the dialog open.
        cx.update_window(dlg_handle, |_, window, cx| {
            window.render_frame(cx);
            window.click("zedis-dialog-ok", cx);
        })
        .expect("submit empty");
        cx.run_until_parked();
        cx.update_window(dlg_handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window.try_find("zedis-dialog-ok").is_some(),
                "invalid import must keep the dialog open"
            );
        })
        .expect("dialog stayed open");

        // Write Tiny RDM YAML via clipboard paste, tick Shared checkbox, and submit.
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(yaml.to_string()));
        cx.update_window(dlg_handle, |_, window, cx| {
            window.render_frame(cx);
            window.press("secondary-v", cx);
            window.render_frame(cx);
            window.click(IMPORT_SHARED_CHECKBOX_ID, cx);
            window.render_frame(cx);
            window.click("zedis-dialog-ok", cx);
        })
        .expect("paste, toggle shared, and import");

        wait_for_server_list_update(cx, &saved);
        let imported = get_servers().expect("saved servers");
        assert_eq!(imported.len(), 2);
        assert!(
            imported
                .iter()
                .all(|s| s.owner.as_deref() == Some(RedisServer::OWNER_SHARED)),
            "all imported servers should carry OWNER_SHARED when checkbox is ticked: {imported:?}"
        );

        // Unticked on bridge assigns OWNER_SELF.
        set_servers_cache(Vec::new());
        saved.set(false);
        cx.update_window(dlg_handle, |_, window, cx| {
            dlg_servers.update(cx, |s, cx| s.import_server_dialog(window, cx));
        })
        .expect("open bridge unticked import dialog");
        cx.run_until_parked();
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("redis://10.9.8.7:6379".to_string()));
        cx.update_window(dlg_handle, |_, window, cx| {
            window.render_frame(cx);
            window.press("secondary-v", cx);
            window.render_frame(cx);
            window.click("zedis-dialog-ok", cx);
        })
        .expect("import private on bridge");
        wait_for_server_list_update(cx, &saved);
        let bridge_private = get_servers().expect("bridge private server");
        assert_eq!(bridge_private.len(), 1);
        assert_eq!(bridge_private[0].owner.as_deref(), Some(RedisServer::OWNER_SELF));

        // On desktop (not signed into bridge), imported owner stays None.
        let _desktop_guard = BridgePretendGuard::new(false);
        set_servers_cache(Vec::new());
        saved.set(false);
        cx.update_window(dlg_handle, |_, window, cx| {
            dlg_servers.update(cx, |s, cx| s.import_server_dialog(window, cx));
        })
        .expect("open desktop import dialog");
        cx.run_until_parked();
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("redis://10.9.8.8:6379".to_string()));
        cx.update_window(dlg_handle, |_, window, cx| {
            window.render_frame(cx);
            window.press("secondary-v", cx);
            window.render_frame(cx);
            window.click("zedis-dialog-ok", cx);
        })
        .expect("import on desktop");
        wait_for_server_list_update(cx, &saved);
        let desktop_saved = get_servers().expect("desktop server");
        assert_eq!(desktop_saved.len(), 1);
        assert_eq!(desktop_saved[0].owner, None);
    }
}
