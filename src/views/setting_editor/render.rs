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

//! Section-by-section rendering for [`ZedisSettingEditor`].

use super::{SectionRows, SettingsSection, ZedisSettingEditor};
#[cfg(not(target_family = "wasm"))]
use crate::helpers::is_app_store_build;
use crate::states::{ZedisGlobalStore, update_app_state_and_save};
#[cfg(not(target_family = "wasm"))]
use crate::states::{i18n_common, i18n_settings};
use gpui::{Context, Window, prelude::*};
#[cfg(not(target_family = "wasm"))]
use gpui_kit::component::{Sizable, button::Button, clipboard::Clipboard, h_flex};
use gpui_kit::component::{
    input::{Input, NumberInput},
    switch::Switch,
};

impl ZedisSettingEditor {
    fn append_appearance_and_datetime_rows(&self, page: SectionRows, cx: &mut Context<Self>) -> SectionRows {
        page
            // — Appearance —
            .section(cx, SettingsSection::Appearance)
            .child(Self::render_setting_row(cx, "theme", self.theme_select.clone()))
            .child(Self::render_setting_row(
                cx,
                "font_size",
                NumberInput::new(&self.font_size_state),
            ))
            .child(Self::render_setting_row(
                cx,
                "editor_font_size",
                NumberInput::new(&self.editor_font_size_state),
            ))
            .child(Self::render_setting_row(
                cx,
                "row_density",
                self.row_density_select.clone(),
            ))
            .child(Self::render_setting_row(cx, "ui_font", self.ui_font_select.clone()))
            .child(Self::render_setting_row(cx, "mono_font", self.mono_font_select.clone()))
            .child(Self::render_setting_row(cx, "lang", self.locale_select.clone()))
            // — Date & time —
            .section(cx, SettingsSection::DateTime)
            .child(Self::render_setting_row(cx, "time_zone", self.time_zone_select.clone()))
            .child(Self::render_setting_row(
                cx,
                "date_format",
                self.date_format_select.clone(),
            ))
    }

    fn append_key_and_tabs_rows(&self, page: SectionRows, cx: &mut Context<Self>) -> SectionRows {
        page
            // — Key Behavior —
            .section(cx, SettingsSection::KeyBehavior)
            .child(Self::render_setting_row(
                cx,
                "max_key_tree_depth",
                NumberInput::new(&self.max_key_tree_depth_state),
            ))
            .child(Self::render_setting_row(
                cx,
                "key_scan_count",
                Input::new(&self.key_scan_count_state),
            ))
            .child(Self::render_setting_row(
                cx,
                "auto_expand_threshold",
                Input::new(&self.auto_expand_threshold_state),
            ))
            .child(Self::render_setting_row(
                cx,
                "show_key_tree_ttl",
                Switch::new("show-key-tree-ttl")
                    .checked(self.show_key_tree_ttl)
                    .on_click(cx.listener(|this, checked: &bool, _window, cx| {
                        this.show_key_tree_ttl = *checked;
                        let enabled = *checked;
                        update_app_state_and_save(cx, "save_show_key_tree_ttl", move |state, _| {
                            state.set_show_key_tree_ttl(enabled);
                        });
                    })),
            ))
            .child(Self::render_setting_row(cx, "json_view", self.json_view_select.clone()))
            .children(self.render_soft_delete_row(cx))
            .child(Self::render_setting_row(
                cx,
                "max_truncate_length",
                Input::new(&self.max_truncate_length_state),
            ))
            .child(Self::render_setting_row(
                cx,
                "value_search_scan_cap",
                Input::new(&self.value_search_scan_cap_state),
            ))
            .child(Self::render_setting_row(
                cx,
                "value_search_time_budget",
                Input::new(&self.value_search_time_budget_state),
            ))
            .child(Self::render_setting_row(
                cx,
                "value_search_max_matches",
                Input::new(&self.value_search_max_matches_state),
            ))
            // — Workspace Tabs —
            .section(cx, SettingsSection::Tabs)
            .child(Self::render_setting_row(
                cx,
                "restore_session_on_startup",
                Switch::new("restore-session-on-startup")
                    .checked(self.restore_session_on_startup)
                    .on_click(cx.listener(|this, checked: &bool, _window, cx| {
                        this.restore_session_on_startup = *checked;
                        let enabled = *checked;
                        update_app_state_and_save(cx, "save_restore_session_on_startup", move |state, _| {
                            state.set_restore_session_on_startup(enabled);
                        });
                    })),
            ))
            .child(Self::render_setting_row(
                cx,
                "sidebar_click_new_tab",
                Switch::new("sidebar-click-new-tab")
                    .checked(self.sidebar_click_new_tab)
                    .on_click(cx.listener(|this, checked: &bool, _window, cx| {
                        this.sidebar_click_new_tab = *checked;
                        let enabled = *checked;
                        update_app_state_and_save(cx, "save_sidebar_click_new_tab", move |state, _| {
                            state.set_sidebar_click_new_tab(enabled);
                        });
                    })),
            ))
    }

    #[cfg(not(target_family = "wasm"))]
    fn append_redis_and_ai_rows(&self, page: SectionRows, cx: &mut Context<Self>) -> SectionRows {
        page
            // — Redis Connection —
            .section(cx, SettingsSection::Redis)
            .child(Self::render_setting_row(
                cx,
                "redis_connection_timeout",
                Input::new(&self.redis_connection_timeout_state),
            ))
            .child(Self::render_setting_row(
                cx,
                "redis_response_timeout",
                Input::new(&self.redis_response_timeout_state),
            ))
            // — AI Analysis —
            .section(cx, SettingsSection::Ai)
            .child(Self::render_setting_row(
                cx,
                "ai_base_url",
                Input::new(&self.ai_base_url_state),
            ))
            .child(Self::render_setting_row(
                cx,
                "ai_api_key",
                Input::new(&self.ai_api_key_state).mask_toggle(),
            ))
            .child(Self::render_setting_row(
                cx,
                "ai_model",
                Input::new(&self.ai_model_state),
            ))
    }

    #[cfg(not(target_family = "wasm"))]
    fn append_system_and_local_data_rows(&self, page: SectionRows, cx: &mut Context<Self>) -> SectionRows {
        page
            // — System —
            .section(cx, SettingsSection::System)
            .child(Self::render_setting_row(
                cx,
                "http_proxy",
                Input::new(&self.http_proxy_state),
            ))
            .when(cfg!(not(target_os = "linux")), |this| {
                this.child(Self::render_setting_row(
                    cx,
                    "tray_enabled",
                    Switch::new("tray-enabled")
                        .checked(self.tray_enabled)
                        .on_click(cx.listener(|this, checked: &bool, _window, cx| {
                            this.tray_enabled = *checked;
                            let enabled = *checked;
                            update_app_state_and_save(cx, "save_tray_enabled", move |state, _| {
                                state.set_tray_enabled(enabled);
                            });
                        })),
                ))
            })
            // App Store builds update via the App Store — the toggle would
            // control a check that `check_for_updates` refuses to run, so
            // hide it alongside the menu entries.
            .when(!is_app_store_build(), |this| {
                this.child(Self::render_setting_row(
                    cx,
                    "auto_update_check",
                    Switch::new("auto-update-check")
                        .checked(self.auto_update_check)
                        .on_click(cx.listener(|this, checked: &bool, _window, cx| {
                            this.auto_update_check = *checked;
                            let enabled = *checked;
                            update_app_state_and_save(cx, "save_auto_update_check", move |state, _| {
                                state.set_auto_update_check(enabled);
                            });
                        })),
                ))
                .child(Self::render_setting_row(
                    cx,
                    "update_prerelease",
                    Switch::new("update-prerelease")
                        .checked(self.update_prerelease)
                        .on_click(cx.listener(|this, checked: &bool, _window, cx| {
                            this.update_prerelease = *checked;
                            let enabled = *checked;
                            update_app_state_and_save(cx, "save_update_prerelease", move |state, _| {
                                state.set_update_prerelease(enabled);
                            });
                        })),
                ))
            })
            .child(Self::render_setting_row(
                cx,
                "config_dir",
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_1()
                    .child(Input::new(&self.config_dir_state).flex_1())
                    .child(
                        Clipboard::new("copy-config-dir")
                            .value(self.config_dir_state.read(cx).value())
                            .tooltip(i18n_common(cx, "copy")),
                    ),
            ))
            // Linux registers the scheme through the desktop entry and
            // Windows through the installer; only macOS has a runtime
            // hook (Launch Services) worth a button.
            .when(cfg!(target_os = "macos"), |this| {
                this.child(Self::render_setting_row(
                    cx,
                    "url_scheme",
                    Button::new("register-url-scheme")
                        .small()
                        .outline()
                        .label(i18n_settings(cx, "url_scheme_button"))
                        .on_click(cx.listener(|this, _, window, cx| this.register_url_scheme(window, cx))),
                ))
            })
            .child(Self::render_setting_row(
                cx,
                "keybindings_file",
                Button::new("edit-keybindings")
                    .small()
                    .outline()
                    .label(i18n_settings(cx, "keybindings_edit"))
                    .on_click(cx.listener(|_this, _, window, cx| Self::open_keybindings_file(window, cx))),
            ))
            // — Local data —
            .section(cx, SettingsSection::LocalData)
            .child(Self::render_setting_row(
                cx,
                "local_data_export",
                Button::new("export-local-data")
                    .small()
                    .outline()
                    .label(i18n_settings(cx, "local_data_export_button"))
                    .on_click(cx.listener(|this, _, window, cx| this.export_local_data(window, cx))),
            ))
            .child(Self::render_setting_row(
                cx,
                "local_data_import",
                Button::new("import-local-data")
                    .small()
                    .outline()
                    .label(i18n_settings(cx, "local_data_import_button"))
                    .on_click(cx.listener(|this, _, window, cx| this.import_local_data(window, cx))),
            ))
    }
}

impl Render for ZedisSettingEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(rem) = cx.global::<ZedisGlobalStore>().read(cx).font_rem_px() {
            window.set_rem_size(rem);
        }
        // The language changed under what `new` built: build it again, on
        // the section the user is looking at. The focus was in the list the
        // change was made from, which goes with the old build.
        if cx.global::<ZedisGlobalStore>().read(cx).locale() != self.built_in {
            let section = self.section;
            *self = Self::new(window, cx);
            self.section = section;
            self.focus_handle.focus(window, cx);
        }

        let page = SectionRows::new(self.section);
        let page = self.append_appearance_and_datetime_rows(page, cx);
        let page = self.append_key_and_tabs_rows(page, cx);
        // The four sections below are the installed application's: how it
        // dials Redis (in the browser the bridge dials, with its own
        // timeouts), the assistant's HTTP endpoint (the page has no HTTP
        // client for it), the tray / updater / proxy / config directory, and
        // the backup file. A page lists none of them — a section that is
        // never started is not in the list on the left either.
        #[cfg(not(target_family = "wasm"))]
        let page = {
            let page = self.append_redis_and_ai_rows(page, cx);
            self.append_system_and_local_data_rows(page, cx)
        };
        self.render_sections(page, window, cx)
    }
}
