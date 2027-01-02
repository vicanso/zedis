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

//! Portable user preferences stored in `zedis.toml` (and synced to the
//! bridge's `/v1/page-data` in the browser build).

use super::*;

/// Portable user preferences separated from per-device workspace session state
/// and desktop-only host fields.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UserPreferences {
    pub(super) locale: Option<String>,
    pub(super) theme: Option<String>,
    /// Selected named theme from the registry (e.g. "Ayu Dark"). Takes
    /// precedence over the `theme` mode; `None` falls back to Light/Dark/System.
    pub(super) theme_name: Option<String>,
    pub(super) font_size: Option<FontSize>,
    /// UI font size in rem px from Settings (and ⌘+/⌘−).
    pub(super) font_rem_px: Option<f32>,
    /// Value/code editor font size in px from Settings (`10..=28`).
    #[serde(default)]
    pub(super) editor_font_size_px: Option<f32>,
    /// User-chosen UI font family (all non-mono text).
    pub(super) ui_font_family: Option<String>,
    /// User-chosen monospace font family (code / tables / terminal).
    pub(super) mono_font_family: Option<String>,
    pub(super) max_key_tree_depth: Option<usize>,
    pub(super) auto_expand_threshold: Option<usize>,
    pub(super) key_scan_count: Option<usize>,
    /// Multi-database search palette: per-server SCAN result cap.
    pub(super) multi_search_scan_count: Option<usize>,
    /// Value search: keys examined per search before stopping (`None` ⇒ 10k).
    pub(super) value_search_scan_cap: Option<usize>,
    /// Value search: wall-clock budget in seconds (`None` ⇒ 10s).
    pub(super) value_search_time_budget_secs: Option<u64>,
    /// Value search: matches kept before truncating (`None` ⇒ 500).
    pub(super) value_search_max_matches: Option<usize>,
    pub(super) max_truncate_length: Option<usize>,
    pub(super) tray_enabled: Option<bool>,
    /// When `true` (default), deleting a single key stashes its DUMP payload
    /// into the recycle bin (24h retention).
    pub(super) soft_delete: Option<bool>,
    /// When `true`, the key tree fetches TTL per key during SCAN.
    pub(super) show_key_tree_ttl: Option<bool>,
    /// Whether the key tree shows keys as a flat list (`true`).
    pub(super) key_tree_flat_view: Option<bool>,
    /// When `true`, the Live Monitor includes Zedis's own commands.
    pub(super) monitor_show_own_commands: Option<bool>,
    /// When `true`, the Slow Log includes Zedis's own commands.
    #[serde(default)]
    pub(super) slowlog_show_own_commands: Option<bool>,
    /// When `true`, the Clients panel includes Zedis's own connections.
    #[serde(default)]
    pub(super) clients_show_own: Option<bool>,
    /// When `true`, clicking a server in the sidebar opens a workspace tab.
    pub(super) sidebar_click_new_tab: Option<bool>,
    /// When `true` (default), reopen the previous session's connection and workspace tabs on launch.
    #[serde(default)]
    pub(super) restore_session_on_startup: Option<bool>,
    /// Preferred row density in the key tree and collection tables.
    #[serde(default)]
    pub(super) row_density: Option<RowDensity>,
    /// Pinned tool shortcuts under the active connection in the sidebar.
    #[serde(default, deserialize_with = "prefs::deserialize_sidebar_shortcuts")]
    pub(super) sidebar_shortcuts: Option<Vec<SidebarShortcut>>,
    /// Base URL of the OpenAI-compatible endpoint used by AI features.
    pub(super) ai_base_url: Option<String>,
    /// Model name passed to the AI endpoint.
    pub(super) ai_model: Option<String>,
    /// How the terminal renders replies (`text` / `table` / `json`).
    pub(super) terminal_reply_format: Option<String>,
    /// Whether the app checks GitHub for a newer release on startup.
    pub(super) auto_update_check: Option<bool>,
    /// Follow pre-releases and nightly builds as well as stable releases.
    pub(super) update_prerelease: Option<bool>,
    /// Zone every rendered timestamp uses: `"local"` (default) or `"utc"`.
    pub(super) time_zone: Option<String>,
    /// Date + time layout id (`helpers::DATE_FORMATS`); unset = ISO-like.
    pub(super) date_format: Option<String>,
    /// How a JSON value opens in the editor: `"text"` or `"tree"`.
    pub(super) json_view: Option<String>,
    /// Whether the value diff opens as one column (`true`) or side by side.
    pub(super) diff_unified: Option<bool>,
    /// How the server list orders cards inside each group.
    pub(super) server_sort: Option<String>,
    /// One-time onboarding hints already dismissed by the user.
    pub(super) dismissed_hints: Option<Vec<String>>,
    // Keep TOML-table struct fields at the end so direct `toml::to_string` on
    // `UserPreferences` emits tables after scalars.
    pub(super) redis_connection_timeout: Option<Duration>,
    pub(super) redis_response_timeout: Option<Duration>,
}

impl ZedisAppState {
    /// Effective UI font size in rem px: the Settings value if set, else the
    /// legacy `font_size` enum's pixels, else `None` (falls through to
    /// `Theme::font_size`, which Zedis pins to [`crate::helpers::DEFAULT_UI_FONT_SIZE`]).
    pub fn font_rem_px(&self) -> Option<f32> {
        self.prefs
            .font_rem_px
            .or_else(|| self.prefs.font_size.and_then(FontSize::to_pixels))
    }

    pub fn set_font_rem_px(&mut self, px: Option<f32>) {
        // Epsilon compare since the control steps in whole px and clippy
        // forbids `==` on f32.
        self.prefs.font_rem_px = px.filter(|v| (*v - DEFAULT_UI_FONT_SIZE).abs() >= f32::EPSILON);
    }

    /// Value/code editor font size in pixels, `None` when using the default (13 px).
    pub fn editor_font_size_px(&self) -> Option<f32> {
        self.prefs.editor_font_size_px
    }

    pub fn set_editor_font_size_px(&mut self, px: Option<f32>) {
        self.prefs.editor_font_size_px = px
            .map(|v| v.round().clamp(EDITOR_FONT_SIZE_MIN, EDITOR_FONT_SIZE_MAX))
            .filter(|v| (*v - DEFAULT_EDITOR_FONT_SIZE).abs() >= f32::EPSILON);
    }

    /// UI font family, `None` when unset or blank (falls back to system).
    pub fn ui_font_family(&self) -> Option<String> {
        self.prefs.ui_font_family.clone().filter(|s| !s.trim().is_empty())
    }

    pub fn set_ui_font_family(&mut self, name: Option<String>) {
        self.prefs.ui_font_family = name.filter(|s| !s.trim().is_empty());
    }

    /// Monospace font family, `None` when unset or blank (falls back to
    /// bundled JetBrains Mono).
    pub fn mono_font_family(&self) -> Option<String> {
        self.prefs.mono_font_family.clone().filter(|s| !s.trim().is_empty())
    }

    pub fn set_mono_font_family(&mut self, name: Option<String>) {
        self.prefs.mono_font_family = name.filter(|s| !s.trim().is_empty());
    }

    pub fn max_key_tree_depth(&self) -> usize {
        self.prefs.max_key_tree_depth.unwrap_or(5)
    }

    pub fn set_max_key_tree_depth(&mut self, max_key_tree_depth: usize) {
        if max_key_tree_depth == 0 {
            self.prefs.max_key_tree_depth = None;
            return;
        }
        self.prefs.max_key_tree_depth = Some(max_key_tree_depth);
    }

    /// `None` — an empty field, or a zero — means the default.
    pub fn set_redis_connection_timeout(&mut self, redis_connection_timeout: Option<Duration>) {
        let redis_connection_timeout = redis_connection_timeout.filter(|t| !t.is_zero());
        #[cfg(not(target_family = "wasm"))]
        set_redis_connection_timeout(redis_connection_timeout.unwrap_or(DEFAULT_CONNECTION_TIMEOUT));
        self.prefs.redis_connection_timeout = redis_connection_timeout;
    }

    /// The same for the per-command timeout.
    pub fn set_redis_response_timeout(&mut self, redis_response_timeout: Option<Duration>) {
        let redis_response_timeout = redis_response_timeout.filter(|t| !t.is_zero());
        #[cfg(not(target_family = "wasm"))]
        set_redis_response_timeout(redis_response_timeout.unwrap_or(DEFAULT_RESPONSE_TIMEOUT));
        self.prefs.redis_response_timeout = redis_response_timeout;
    }

    pub fn theme(&self) -> Option<ThemeMode> {
        match self.prefs.theme.as_deref() {
            Some(LIGHT_THEME_MODE) => Some(ThemeMode::Light),
            Some(DARK_THEME_MODE) => Some(ThemeMode::Dark),
            _ => None,
        }
    }

    /// The selected named theme, if any (overrides the Light/Dark/System mode).
    pub fn theme_name(&self) -> Option<String> {
        self.prefs.theme_name.clone()
    }

    pub fn set_theme_name(&mut self, name: Option<String>) {
        self.prefs.theme_name = name;
    }

    /// The UI language: the saved choice when it is a bundled locale, else
    /// the OS language clamped to one (never a code the app can't render).
    pub fn locale(&self) -> &str {
        match self.prefs.locale.as_deref() {
            Some(locale) if SUPPORTED_LOCALES.contains(&locale) => locale,
            _ => system_language(),
        }
    }

    pub fn set_theme(&mut self, theme: Option<ThemeMode>) {
        // Picking a Light/Dark/System mode clears any named theme so the mode
        // actually takes effect (the two are mutually exclusive).
        self.prefs.theme_name = None;
        match theme {
            Some(ThemeMode::Light) => {
                self.prefs.theme = Some(LIGHT_THEME_MODE.to_string());
            }
            Some(ThemeMode::Dark) => {
                self.prefs.theme = Some(DARK_THEME_MODE.to_string());
            }
            _ => {
                self.prefs.theme = None;
            }
        }
    }

    pub fn set_locale(&mut self, locale: String) {
        self.prefs.locale = Some(locale);
    }

    pub fn max_truncate_length(&self) -> usize {
        self.prefs.max_truncate_length.unwrap_or(1000)
    }

    pub fn set_max_truncate_length(&mut self, max_truncate_length: usize) {
        if max_truncate_length == 0 {
            self.prefs.max_truncate_length = None;
            return;
        }
        self.prefs.max_truncate_length = Some(max_truncate_length);
    }

    pub fn redis_connection_timeout(&self) -> String {
        timeout_text(self.prefs.redis_connection_timeout.unwrap_or(Duration::from_secs(10)))
    }

    pub fn redis_response_timeout(&self) -> String {
        timeout_text(self.prefs.redis_response_timeout.unwrap_or(Duration::from_secs(20)))
    }

    pub fn key_scan_count(&self) -> usize {
        self.prefs
            .key_scan_count
            .unwrap_or(DEFAULT_KEY_SCAN_COUNT)
            .clamp(MIN_KEY_SCAN_COUNT, MAX_KEY_SCAN_COUNT)
    }

    /// The count chosen in Settings, `None` while it is left at its default.
    pub fn key_scan_count_setting(&self) -> Option<usize> {
        self.prefs.key_scan_count
    }

    pub fn set_key_scan_count(&mut self, key_scan_count: usize) {
        if key_scan_count == 0 {
            self.prefs.key_scan_count = None;
            return;
        }
        self.prefs.key_scan_count = Some(key_scan_count.clamp(MIN_KEY_SCAN_COUNT, MAX_KEY_SCAN_COUNT));
    }

    pub fn multi_search_scan_count(&self) -> usize {
        self.prefs.multi_search_scan_count.unwrap_or(10)
    }

    pub fn set_multi_search_scan_count(&mut self, count: usize) {
        self.prefs.multi_search_scan_count = if count == 0 { None } else { Some(count.clamp(10, 5_000)) };
    }

    pub fn value_search_scan_cap(&self) -> usize {
        self.prefs.value_search_scan_cap.unwrap_or(10_000)
    }

    pub fn set_value_search_scan_cap(&mut self, cap: usize) {
        self.prefs.value_search_scan_cap = if cap == 0 {
            None
        } else {
            Some(cap.clamp(1_000, 1_000_000))
        };
    }

    pub fn value_search_time_budget_secs(&self) -> u64 {
        self.prefs.value_search_time_budget_secs.unwrap_or(10)
    }

    pub fn set_value_search_time_budget_secs(&mut self, secs: u64) {
        self.prefs.value_search_time_budget_secs = if secs == 0 { None } else { Some(secs.clamp(3, 300)) };
    }

    pub fn value_search_max_matches(&self) -> usize {
        self.prefs.value_search_max_matches.unwrap_or(500)
    }

    pub fn set_value_search_max_matches(&mut self, max: usize) {
        self.prefs.value_search_max_matches = if max == 0 { None } else { Some(max.clamp(50, 10_000)) };
    }

    pub fn auto_expand_threshold(&self) -> usize {
        self.prefs.auto_expand_threshold.unwrap_or(100)
    }

    pub fn set_auto_expand_threshold(&mut self, auto_expand_threshold: usize) {
        if auto_expand_threshold == 0 {
            self.prefs.auto_expand_threshold = None;
            return;
        }
        self.prefs.auto_expand_threshold = Some(auto_expand_threshold);
    }

    pub fn tray_enabled(&self) -> bool {
        self.prefs.tray_enabled.unwrap_or(true)
    }

    pub fn set_tray_enabled(&mut self, enabled: bool) {
        self.prefs.tray_enabled = Some(enabled);
    }

    pub fn sidebar_click_new_tab(&self) -> bool {
        self.prefs.sidebar_click_new_tab.unwrap_or(false)
    }

    pub fn set_sidebar_click_new_tab(&mut self, enabled: bool) {
        self.prefs.sidebar_click_new_tab = Some(enabled);
    }

    /// Whether launching the app reopens the previous session's active
    /// connection and workspace tabs (`true` by default; `false` always starts
    /// on the Connections page unless overridden by a CLI/URL deep link).
    pub fn restore_session_on_startup(&self) -> bool {
        self.prefs.restore_session_on_startup.unwrap_or(true)
    }

    pub fn set_restore_session_on_startup(&mut self, enabled: bool) {
        self.prefs.restore_session_on_startup = Some(enabled);
    }

    /// Whether a delete puts the key in the recycle bin first — the local
    /// database's on the desktop, the bridge's in the browser (`trash_store`).
    pub fn soft_delete(&self) -> bool {
        self.prefs.soft_delete.unwrap_or(true)
    }

    pub fn set_soft_delete(&mut self, enabled: bool) {
        self.prefs.soft_delete = Some(enabled);
    }

    pub fn show_key_tree_ttl(&self) -> bool {
        self.prefs.show_key_tree_ttl.unwrap_or(true)
    }

    pub fn set_show_key_tree_ttl(&mut self, enabled: bool) {
        self.prefs.show_key_tree_ttl = Some(enabled);
    }

    /// Whether the key tree opens in flat-list mode, as it was last left.
    pub fn key_tree_flat_view(&self) -> bool {
        self.prefs.key_tree_flat_view.unwrap_or(false)
    }

    pub fn set_key_tree_flat_view(&mut self, flat: bool) {
        self.prefs.key_tree_flat_view = Some(flat);
    }

    pub fn monitor_show_own_commands(&self) -> bool {
        self.prefs.monitor_show_own_commands.unwrap_or(false)
    }

    pub fn set_monitor_show_own_commands(&mut self, enabled: bool) {
        self.prefs.monitor_show_own_commands = Some(enabled);
    }

    pub fn ai_base_url(&self) -> String {
        self.prefs.ai_base_url.clone().unwrap_or_default()
    }

    pub fn set_ai_base_url(&mut self, base_url: String) {
        let base_url = base_url.trim().to_string();
        self.prefs.ai_base_url = if base_url.is_empty() { None } else { Some(base_url) };
    }

    /// Model name passed to the AI endpoint. Empty when unset.
    pub fn ai_model(&self) -> String {
        self.prefs.ai_model.clone().unwrap_or_default()
    }

    pub fn set_ai_model(&mut self, model: String) {
        let model = model.trim().to_string();
        self.prefs.ai_model = if model.is_empty() { None } else { Some(model) };
    }

    /// Whether the AI features have an endpoint configured.
    pub fn ai_configured(&self) -> bool {
        self.prefs.ai_base_url.is_some()
    }

    /// The terminal's reply rendering; text unless a known name is stored.
    pub fn terminal_reply_format(&self) -> ReplyFormat {
        self.prefs
            .terminal_reply_format
            .as_deref()
            .and_then(ReplyFormat::from_name)
            .unwrap_or_default()
    }

    pub fn set_terminal_reply_format(&mut self, format: ReplyFormat) {
        self.prefs.terminal_reply_format = Some(format.as_str().to_string());
    }

    /// Whether the app checks GitHub for a newer release on startup.
    pub fn auto_update_check(&self) -> bool {
        self.prefs.auto_update_check.unwrap_or(true)
    }

    pub fn set_auto_update_check(&mut self, enabled: bool) {
        self.prefs.auto_update_check = Some(enabled);
    }

    /// Whether the update check also considers pre-releases and the nightly build.
    pub fn update_prerelease(&self) -> bool {
        self.prefs.update_prerelease.unwrap_or_else(is_nightly_build)
    }

    pub fn set_update_prerelease(&mut self, enabled: bool) {
        self.prefs.update_prerelease = Some(enabled);
    }

    pub fn time_zone(&self) -> TimeZonePref {
        self.prefs
            .time_zone
            .as_deref()
            .map(TimeZonePref::from_name)
            .unwrap_or_default()
    }

    pub fn set_time_zone(&mut self, zone: TimeZonePref) {
        self.prefs.time_zone = Some(zone.name().to_string());
    }

    pub fn date_format(&self) -> String {
        self.prefs
            .date_format
            .clone()
            .unwrap_or_else(|| DEFAULT_DATE_FORMAT.to_string())
    }

    pub fn set_date_format(&mut self, id: &str) {
        self.prefs.date_format = Some(id.to_string());
    }

    /// How a JSON value opens in the editor.
    pub fn json_view(&self) -> JsonView {
        self.prefs
            .json_view
            .as_deref()
            .map(JsonView::from_name)
            .unwrap_or_default()
    }

    pub fn set_json_view(&mut self, view: JsonView) {
        self.prefs.json_view = Some(view.name().to_string());
    }

    /// Whether the value diff opens as one column, as it was last left.
    pub fn diff_unified(&self) -> bool {
        self.prefs.diff_unified.unwrap_or(false)
    }

    pub fn set_diff_unified(&mut self, unified: bool) {
        self.prefs.diff_unified = Some(unified);
    }

    /// Server-list order id — see `ServerSort` in the servers view.
    pub fn server_sort(&self) -> String {
        self.prefs.server_sort.clone().unwrap_or_else(|| "manual".to_string())
    }

    pub fn set_server_sort(&mut self, id: &str) {
        self.prefs.server_sort = Some(id.to_string());
    }

    /// Whether a one-time onboarding hint has already been shown.
    pub fn hint_dismissed(&self, key: &str) -> bool {
        self.prefs
            .dismissed_hints
            .as_ref()
            .is_some_and(|list| list.iter().any(|k| k == key))
    }

    /// Mark a one-time onboarding hint as seen so it never fires again.
    pub fn dismiss_hint(&mut self, key: &str) {
        let list = self.prefs.dismissed_hints.get_or_insert_default();
        if !list.iter().any(|k| k == key) {
            list.push(key.to_string());
        }
    }
}
