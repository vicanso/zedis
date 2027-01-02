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

//! State persistence, secret sealing, debounced config saves, quit flushing,
//! and shared dialog/layout helpers for [`ZedisAppState`].

use super::*;
use crate::constants::effective_sidebar_width;
#[cfg(target_family = "wasm")]
use crate::helpers::format_human_duration;
#[cfg(not(target_family = "wasm"))]
use crate::helpers::get_or_create_config_dir;
#[cfg(target_family = "wasm")]
use crate::helpers::{browser_store_path, load_config_with_recovery};
#[cfg(not(target_family = "wasm"))]
use crate::helpers::{decrypt, encrypt};
#[cfg(not(target_family = "wasm"))]
use crate::helpers::{format_human_duration, write_file_atomic_with_backup};
#[cfg(target_family = "wasm")]
use crate::helpers::{write_file_atomic, write_file_atomic_with_backup};
#[cfg(target_family = "wasm")]
use crate::states::{page_account, save_preferences};
#[cfg(test)]
use crate::test_support::isolate_config;
use gpui_kit::component::dialog::DialogButtonProps;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use tracing::info;

/// Serialize via `toml::Value` so flattened structs (`prefs` + `session`)
/// and mixed scalar/table fields never fail with `ValueAfterTable`.
pub(super) fn to_state_toml<T: Serialize>(value: &T) -> Result<String> {
    let table = toml::Value::try_from(value)?;
    Ok(toml::to_string(&table)?)
}

#[cfg(not(target_family = "wasm"))]
pub(super) fn app_state_path() -> Result<PathBuf> {
    let path = get_or_create_config_dir()?.join("zedis.toml");
    if path.exists() {
        return Ok(path);
    }
    std::fs::write(&path, "")?;
    Ok(path)
}

/// In a browser, portable preferences live in `zedis.toml` under `localStorage`
/// and mirror to the bridge's `/v1/page-data`.
#[cfg(target_family = "wasm")]
pub(super) fn app_state_path() -> Result<PathBuf> {
    Ok(browser_store_path("zedis.toml"))
}

/// In a browser, workspace session (tabs, route, widths) stays device-local
/// and scoped per account when known.
#[cfg(target_family = "wasm")]
pub(super) fn workspace_session_path() -> PathBuf {
    match page_account().filter(|a| !a.is_empty()) {
        Some(account) => browser_store_path(&format!("workspace-session/{account}.toml")),
        None => browser_store_path("workspace-session.toml"),
    }
}

#[cfg(target_family = "wasm")]
pub(super) fn try_new_web() -> Result<ZedisAppState> {
    let prefs_path = app_state_path()?;
    let loaded_prefs = load_config_with_recovery(&prefs_path, |text| {
        toml::from_str::<UserPreferences>(text).map_err(|e| e.to_string())
    })?;
    let prefs = loaded_prefs.value.unwrap_or_default();

    let session_path = workspace_session_path();
    let loaded_session = load_config_with_recovery(&session_path, |text| {
        toml::from_str::<WorkspaceSession>(text).map_err(|e| e.to_string())
    })?;
    let session = match loaded_session.value {
        Some(session) => session,
        // Upgrade fallback: carry forward session fields from legacy combined `zedis.toml`.
        None => load_config_with_recovery(&prefs_path, |text| {
            toml::from_str::<WorkspaceSession>(text).map_err(|e| e.to_string())
        })?
        .value
        .unwrap_or_default(),
    };
    Ok(ZedisAppState::from_parts(prefs, session, false))
}

#[cfg(not(test))]
fn state_path_for(_state: &ZedisAppState) -> Result<PathBuf> {
    app_state_path()
}

#[cfg(test)]
fn state_path_for(state: &ZedisAppState) -> Result<PathBuf> {
    if let Some(path) = &state.test_state_path {
        #[cfg(not(target_family = "wasm"))]
        if !path.exists() {
            std::fs::write(path, "")?;
        }
        return Ok(path.clone());
    }
    app_state_path()
}

/// The form a secret setting is kept in: encrypted under the machine's key.
#[cfg(not(target_family = "wasm"))]
pub(super) fn seal_secret(value: &str) -> String {
    encrypt(value).unwrap_or_else(|_| value.to_string())
}

#[cfg(target_family = "wasm")]
pub(super) fn seal_secret(value: &str) -> String {
    value.to_string()
}

/// A kept secret read back.
#[cfg(not(target_family = "wasm"))]
pub(super) fn unseal_secret(stored: &str) -> String {
    decrypt(stored).unwrap_or_else(|_| stored.to_string())
}

#[cfg(target_family = "wasm")]
pub(super) fn unseal_secret(stored: &str) -> String {
    stored.to_string()
}

/// Persists the full app state on desktop crash-safely with a `.bak`.
#[cfg(not(target_family = "wasm"))]
pub fn save_app_state(state: &ZedisAppState) -> Result<()> {
    let path = state_path_for(state)?;
    let value = to_state_toml(state)?;
    write_file_atomic_with_backup(&path, value.as_bytes())?;
    Ok(())
}

/// In a browser: persist portable [`UserPreferences`] locally and sync them to
/// the bridge; also flush session state if ready.
#[cfg(target_family = "wasm")]
pub fn save_app_state(state: &ZedisAppState) -> Result<()> {
    let path = state_path_for(state)?;
    let prefs_toml = to_state_toml(&state.prefs)?;
    write_file_atomic_with_backup(&path, prefs_toml.as_bytes())?;
    save_preferences(&prefs_toml);
    save_session_state(state)?;
    Ok(())
}

/// Persists session state on desktop through the combined `zedis.toml` file
/// (skipped while deferred restore is waiting for initial server load).
#[cfg(not(target_family = "wasm"))]
pub fn save_session_state(state: &ZedisAppState) -> Result<()> {
    if state.has_pending_server_restore() {
        return Ok(());
    }
    save_app_state(state)
}

/// Persists only [`WorkspaceSession`] to browser-local storage without syncing
/// per-device tabs or layout noise to the bridge.
#[cfg(target_family = "wasm")]
pub fn save_session_state(state: &ZedisAppState) -> Result<()> {
    if state.has_pending_server_restore() {
        return Ok(());
    }
    let path = workspace_session_path();
    let value = to_state_toml(&state.session)?;
    write_file_atomic(&path, value.as_bytes())?;
    Ok(())
}

/// Width the content pane actually gets: the viewport minus the sidebar *as it
/// currently is*.
pub fn content_area_width(window: &Window, cx: &App) -> Pixels {
    let store = cx.global::<ZedisGlobalStore>().read(cx);
    let viewport_width = window.viewport_size().width;
    let sidebar = effective_sidebar_width(
        store.sidebar_collapsed(),
        store.sidebar_width(),
        window.rem_size(),
        viewport_width,
    );
    (viewport_width - sidebar).max(Pixels::ZERO)
}

/// Debounce window for high-frequency config saves (panel drags, sliders).
const SAVE_DEBOUNCE: Duration = Duration::from_millis(500);

/// Write the current app state while the app is shutting down.
pub fn flush_app_state_on_quit(cx: &App) {
    cx.on_app_quit(|cx| {
        let state = cx.try_global::<ZedisGlobalStore>().map(|store| store.read(cx).clone());
        async move {
            let Some(state) = state else {
                return;
            };
            match save_app_state(&state) {
                Ok(()) => info!("flushed app state before quitting"),
                Err(e) => error!(error = %e, "failed to flush app state before quitting"),
            }
        }
    })
    .detach();
}

static SAVE_GENERATION: AtomicU64 = AtomicU64::new(0);
static SESSION_SAVE_GENERATION: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, PartialEq, Eq)]
enum SaveScope {
    Preferences,
    Session,
}

fn apply_and_save<F>(cx: &App, action_name: &'static str, scope: SaveScope, refresh: bool, debounce: bool, mutation: F)
where
    F: FnOnce(&mut ZedisAppState, &App) + Send + 'static + Clone,
{
    let store = cx.global::<ZedisGlobalStore>().clone();

    cx.spawn(async move |cx| {
        store.update(cx, |state, cx| mutation(state, cx));

        if debounce {
            let counter = match scope {
                SaveScope::Preferences => &SAVE_GENERATION,
                SaveScope::Session => &SESSION_SAVE_GENERATION,
            };
            let generation = counter.fetch_add(1, Ordering::AcqRel) + 1;
            cx.background_executor().timer(SAVE_DEBOUNCE).await;
            if counter.load(Ordering::Acquire) != generation {
                return;
            }
        }

        let state = store.update(cx, |state, _| state.clone());
        cx.background_executor()
            .spawn(async move {
                let result = match scope {
                    SaveScope::Preferences => save_app_state(&state),
                    SaveScope::Session => save_session_state(&state),
                };
                if let Err(e) = result {
                    error!(error = %e, action = action_name, "Failed to save state");
                } else {
                    info!(action = action_name, "State saved successfully");
                }
            })
            .await;

        if refresh {
            cx.update(|cx| cx.refresh_windows());
        }
    })
    .detach();
}

/// Update portable preferences / app state, persist, and refresh all windows.
#[inline]
pub fn update_app_state_and_save<F>(cx: &App, action_name: &'static str, mutation: F)
where
    F: FnOnce(&mut ZedisAppState, &App) + Send + 'static + Clone,
{
    apply_and_save(cx, action_name, SaveScope::Preferences, true, false, mutation);
}

/// Update portable preferences / app state and persist without refreshing windows.
#[inline]
pub fn update_app_state_and_save_quiet<F>(cx: &App, action_name: &'static str, mutation: F)
where
    F: FnOnce(&mut ZedisAppState, &App) + Send + 'static + Clone,
{
    apply_and_save(cx, action_name, SaveScope::Preferences, false, false, mutation);
}

/// Update portable preferences immediately and debounce persistence + window refresh.
#[inline]
pub fn update_app_state_and_save_debounced<F>(cx: &App, action_name: &'static str, mutation: F)
where
    F: FnOnce(&mut ZedisAppState, &App) + Send + 'static + Clone,
{
    apply_and_save(cx, action_name, SaveScope::Preferences, true, true, mutation);
}

/// Update portable preferences quietly and debounce disk persistence.
#[inline]
pub fn update_app_state_and_save_quiet_debounced<F>(cx: &App, action_name: &'static str, mutation: F)
where
    F: FnOnce(&mut ZedisAppState, &App) + Send + 'static + Clone,
{
    apply_and_save(cx, action_name, SaveScope::Preferences, false, true, mutation);
}

/// Update workspace session state, persist session lifetime, and refresh windows.
#[inline]
pub fn update_session_and_save<F>(cx: &App, action_name: &'static str, mutation: F)
where
    F: FnOnce(&mut ZedisAppState, &App) + Send + 'static + Clone,
{
    apply_and_save(cx, action_name, SaveScope::Session, true, false, mutation);
}

/// Update workspace session state and persist session lifetime quietly.
#[inline]
pub fn update_session_and_save_quiet<F>(cx: &App, action_name: &'static str, mutation: F)
where
    F: FnOnce(&mut ZedisAppState, &App) + Send + 'static + Clone,
{
    apply_and_save(cx, action_name, SaveScope::Session, false, false, mutation);
}

/// Debounced quiet workspace session save (for sidebar / split-pane drag streams).
#[inline]
pub fn update_session_and_save_quiet_debounced<F>(cx: &App, action_name: &'static str, mutation: F)
where
    F: FnOnce(&mut ZedisAppState, &App) + Send + 'static + Clone,
{
    apply_and_save(cx, action_name, SaveScope::Session, false, true, mutation);
}

/// Cancel / **Delete**: the buttons of a confirm that deletes something.
pub fn dialog_button_props(cx: &App) -> DialogButtonProps {
    DialogButtonProps::default()
        .cancel_text(i18n_common(cx, "cancel"))
        .ok_text(i18n_common(cx, "delete"))
}

/// A timeout as the Settings field shows it: whole seconds as a number,
/// and anything finer as a duration (`500ms`, `1s 500ms`).
pub(super) fn timeout_text(timeout: Duration) -> String {
    if timeout.subsec_nanos() == 0 {
        timeout.as_secs().to_string()
    } else {
        format_human_duration(timeout)
    }
}

/// Escalate a destructive-action confirm-dialog body for production servers.
pub fn escalate_dangerous_body(cx: &App, server_id: &str, body: impl Into<SharedString>) -> SharedString {
    let body = body.into();
    let high_risk = get_server(server_id).map(|s| s.is_high_risk_tag()).unwrap_or(false);
    if !high_risk {
        return body;
    }
    let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
    let warning = rust_i18n::t!("danger.high_risk_warning", locale = &locale).to_string();
    format!("{body}\n\n{warning}").into()
}

#[cfg(test)]
impl ZedisAppState {
    /// Fresh default state backed by its own `zedis-test-<n>.toml` inside
    /// the isolated scratch config directory.
    pub(crate) fn for_test() -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        isolate_config();
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path = app_state_path()
            .expect("isolated app state path")
            .with_file_name(format!("zedis-test-{id}.toml"));
        Self {
            test_state_path: Some(path),
            servers_ready: true,
            ..Default::default()
        }
    }

    /// Path where this test state writes its TOML snapshot.
    pub(crate) fn test_file_path(&self) -> PathBuf {
        state_path_for(self).expect("test app state path")
    }

    /// Reload a fresh `ZedisAppState` from this test state's persisted TOML
    /// file through the real `load_config_with_recovery` + `try_load_from` path.
    pub(crate) fn reload_persisted_for_test(&self) -> Result<Self> {
        let path = state_path_for(self)?;
        Self::try_load_from(&path)
    }
}
