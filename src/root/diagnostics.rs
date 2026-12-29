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

//! Diagnostics bundle export from the [`Zedis`] root, assembling system,
//! redacted configuration, panel usage, and the active tab's connection state.

#[cfg(not(target_family = "wasm"))]
mod desktop {
    use crate::connection::servers_toml_redacted;
    use crate::db::PanelUsageManager;
    use crate::helpers::{
        BuildVariant, DiagnosticsInput, export_diagnostics, get_or_create_config_dir, is_app_store_build, platform_info,
    };
    use crate::root::Zedis;
    use crate::startup::{GIT_SHA, VERSION};
    use crate::states::ZedisGlobalStore;
    use gpui::{Context, Window, prelude::*};
    use gpui_kit::component::{WindowExt, notification::Notification};
    use rust_i18n::t;
    use tracing::{error, info};

    impl Zedis {
        /// Writes the diagnostics bundle (see `helpers::diagnostics`) and reveals
        /// it. The summary is assembled here because only the root knows the
        /// active tab's connection.
        pub(in crate::root) fn export_diagnostics(&mut self, window: &mut Window, cx: &mut Context<Self>) {
            let info = platform_info();
            let store = cx.global::<ZedisGlobalStore>().read(cx);
            let mut summary = format!(
                "Zedis diagnostics\nversion: {VERSION} ({GIT_SHA})\nrenderer: {}\nos: {}-{}\narch: {}\nconfig_dir: {}\nlocale: {}\ntheme: {:?} / {:?}\napp_store_build: {}\ntime: {}\n",
                BuildVariant::current().renderer(),
                info.os_type,
                info.version,
                info.architecture,
                get_or_create_config_dir()
                    .map(|d| d.display().to_string())
                    .unwrap_or_default(),
                store.locale(),
                store.theme(),
                store.theme_name(),
                is_app_store_build(),
                jiff::ZonedDateTime::now().strftime("%Y-%m-%dT%H:%M:%S%:z"),
            );
            let app_config = store.redacted_toml().unwrap_or_else(|e| format!("<unavailable: {e}>"));
            let locale = store.locale().to_string();
            let state = self.active_content().read(cx).server_state();
            let state = state.read(cx);
            if !state.server_id().is_empty() {
                let features = state.features();
                let unusable: Vec<String> = features
                    .unusable()
                    .iter()
                    .map(|(c, s)| format!("{} ({s:?})", c.label()))
                    .collect();
                summary.push_str(&format!(
                    "\n[active connection]\nserver_id: {}\nredis_version: {}\nserver_type: {}\nflavor: {}\nreadonly: {}\nhealth: {:?}\nlast_error: {:?}\nfeatures_probed: {}\nunusable_commands: {}\n",
                    state.server_id(),
                    state.version(),
                    state.nodes_description().server_type,
                    features.flavor.label(),
                    state.readonly(),
                    state.connection_health(),
                    state.last_connection_error(),
                    features.probed,
                    if unusable.is_empty() {
                        "none".to_string()
                    } else {
                        unusable.join(", ")
                    },
                ));
            }
            let servers_config = servers_toml_redacted().unwrap_or_else(|e| format!("<unavailable: {e}>"));
            let mut input = DiagnosticsInput {
                summary,
                app_config,
                servers_config,
            };
            input.append_panel_usage(&PanelUsageManager::list_all());
            // Reading the logs and writing the zip is file work: off the UI
            // thread, and the notice lands when it is done.
            cx.spawn_in(window, async move |_, cx| {
                let result = cx.background_spawn(async move { export_diagnostics(&input) }).await;
                let _ = cx.update(|window, cx| match result {
                    Ok(path) => {
                        info!(path = %path.display(), "diagnostics bundle written");
                        let message = t!(
                            "sidebar.diagnostics_saved",
                            path = path.display().to_string(),
                            locale = &locale
                        );
                        window.push_notification(Notification::success(message.to_string()), cx);
                        cx.reveal_path(&path);
                    }
                    Err(e) => {
                        error!(error = %e, "diagnostics bundle failed");
                        let message = t!("sidebar.diagnostics_failed", error = e.to_string(), locale = &locale);
                        window.push_notification(Notification::error(message.to_string()), cx);
                    }
                });
            })
            .detach();
        }
    }
}

#[cfg(target_family = "wasm")]
mod web {
    use crate::root::Zedis;
    use gpui::{Context, Window};
    use tracing::warn;

    impl Zedis {
        /// The bundle is a zip of local files; a tab has neither the files nor
        /// a place to put it. The menu item that reaches this is not offered.
        pub(in crate::root) fn export_diagnostics(&mut self, window: &mut Window, cx: &mut Context<Self>) {
            let _ = (window, cx);
            warn!("the diagnostics bundle is not available in the browser build");
        }
    }
}
