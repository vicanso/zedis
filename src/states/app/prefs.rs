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

//! Display and navigation preferences for [`ZedisAppState`]: row density,
//! customizable sidebar shortcuts, and local-only panel usage recording.

use super::*;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Row density preference for the key tree and collection tables.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RowDensity {
    #[default]
    Comfortable,
    Compact,
}

impl RowDensity {
    pub const ALL: [RowDensity; 2] = [RowDensity::Comfortable, RowDensity::Compact];
}

/// Pinned destination shortcut in the sidebar under the active connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SidebarShortcut {
    Keys,
    Terminal,
    Panel(ServerView),
}

impl SidebarShortcut {
    /// Default 6 shortcuts matching the pre-customization sidebar strip.
    pub const DEFAULT_SHORTCUTS: [SidebarShortcut; 6] = [
        SidebarShortcut::Keys,
        SidebarShortcut::Terminal,
        SidebarShortcut::Panel(ServerView::Metrics),
        SidebarShortcut::Panel(ServerView::Slowlog),
        SidebarShortcut::Panel(ServerView::MemoryAnalysis),
        SidebarShortcut::Panel(ServerView::Clients),
    ];

    /// All pinnable destinations offered in the `Sidebar shortcuts` menu (`Keys` stays pinned).
    pub const ALL_PINNABLE: [SidebarShortcut; 18] = [
        SidebarShortcut::Terminal,
        SidebarShortcut::Panel(ServerView::Metrics),
        SidebarShortcut::Panel(ServerView::Slowlog),
        SidebarShortcut::Panel(ServerView::MemoryAnalysis),
        SidebarShortcut::Panel(ServerView::Clients),
        SidebarShortcut::Panel(ServerView::Monitor),
        SidebarShortcut::Panel(ServerView::Hotkeys),
        SidebarShortcut::Panel(ServerView::KeyspaceNotifications),
        SidebarShortcut::Panel(ServerView::TimeSeriesExplorer),
        SidebarShortcut::Panel(ServerView::Pubsub),
        SidebarShortcut::Panel(ServerView::ValueSearch),
        SidebarShortcut::Panel(ServerView::Search),
        SidebarShortcut::Panel(ServerView::Functions),
        SidebarShortcut::Panel(ServerView::LuaScripts),
        SidebarShortcut::Panel(ServerView::Config),
        SidebarShortcut::Panel(ServerView::Acl),
        SidebarShortcut::Panel(ServerView::Persistence),
        SidebarShortcut::Panel(ServerView::Topology),
    ];

    fn normalize(self) -> Self {
        match self {
            SidebarShortcut::Panel(ServerView::Editor) => SidebarShortcut::Keys,
            other => other,
        }
    }

    /// Stable lowercase identifier for persistence.
    pub fn as_str(self) -> &'static str {
        match self.normalize() {
            SidebarShortcut::Keys => "keys",
            SidebarShortcut::Terminal => "terminal",
            SidebarShortcut::Panel(view) => view.as_str(),
        }
    }

    /// Parse a persisted shortcut token, returning `None` for unknown values.
    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "keys" | "editor" => Some(Self::Keys),
            "terminal" => Some(Self::Terminal),
            other => ServerView::from_name(other).map(Self::Panel),
        }
    }
}

impl Serialize for SidebarShortcut {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for SidebarShortcut {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::from_name(&raw).ok_or_else(|| serde::de::Error::unknown_variant(&raw, &["keys", "terminal", "<panel>"]))
    }
}

/// Deserialize `sidebar_shortcuts`, skipping unknown variants and duplicates gracefully
/// so downgrades or hand-edited configs never invalidate `zedis.toml`.
pub(super) fn deserialize_sidebar_shortcuts<'de, D>(
    deserializer: D,
) -> std::result::Result<Option<Vec<SidebarShortcut>>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw: Option<Vec<String>> = Option::deserialize(deserializer)?;
    Ok(raw.map(|items| {
        let mut seen = Vec::with_capacity(items.len());
        for item in items {
            if let Some(shortcut) = SidebarShortcut::from_name(&item)
                && !seen.contains(&shortcut)
            {
                seen.push(shortcut);
            }
        }
        seen
    }))
}

/// Record a local `ServerView` transition in `zedis-db` off the UI thread.
pub(super) fn record_server_view_open(prev_view: Option<ServerView>, route: &Route, cx: &Context<ZedisAppState>) {
    let Some(view) = route.server_view() else {
        return;
    };
    if prev_view == Some(view) {
        return;
    }
    let panel = view.as_str();
    cx.background_executor()
        .spawn(async move {
            if let Err(e) = zedis_db::PanelUsageManager::record_open(panel) {
                warn!(panel, error = %e, "failed to record panel usage");
            }
        })
        .detach();
}

impl ZedisAppState {
    pub fn row_density(&self) -> RowDensity {
        self.prefs.row_density.unwrap_or_default()
    }

    pub fn set_row_density(&mut self, density: RowDensity) {
        self.prefs.row_density = Some(density);
    }

    /// Update row density and notify subscribers when the effective value changes.
    pub fn apply_row_density(&mut self, density: RowDensity, cx: &mut Context<Self>) {
        let changed = self.row_density() != density;
        self.prefs.row_density = Some(density);
        if changed {
            cx.emit(GlobalEvent::RowDensityChanged(density));
            cx.notify();
        }
    }

    pub fn slowlog_show_own_commands(&self) -> bool {
        self.prefs.slowlog_show_own_commands.unwrap_or(false)
    }

    pub fn set_slowlog_show_own_commands(&mut self, enabled: bool) {
        self.prefs.slowlog_show_own_commands = Some(enabled);
    }

    pub fn apply_slowlog_show_own_commands(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let changed = self.slowlog_show_own_commands() != enabled;
        self.prefs.slowlog_show_own_commands = Some(enabled);
        if changed {
            cx.emit(GlobalEvent::SlowlogShowOwnChanged(enabled));
            cx.notify();
        }
    }

    pub fn clients_show_own(&self) -> bool {
        self.prefs.clients_show_own.unwrap_or(false)
    }

    pub fn set_clients_show_own(&mut self, enabled: bool) {
        self.prefs.clients_show_own = Some(enabled);
    }

    /// Effective pinned sidebar shortcuts, falling back to the default 6 when unset or empty.
    pub fn sidebar_shortcuts(&self) -> Vec<SidebarShortcut> {
        match &self.prefs.sidebar_shortcuts {
            Some(list) if !list.is_empty() => list.clone(),
            _ => SidebarShortcut::DEFAULT_SHORTCUTS.to_vec(),
        }
    }

    /// Whether the user has customized the sidebar shortcuts away from defaults.
    pub fn has_custom_sidebar_shortcuts(&self) -> bool {
        self.prefs
            .sidebar_shortcuts
            .as_ref()
            .is_some_and(|list| !list.is_empty() && list.as_slice() != SidebarShortcut::DEFAULT_SHORTCUTS)
    }

    pub fn is_sidebar_shortcut_pinned(&self, shortcut: SidebarShortcut) -> bool {
        self.sidebar_shortcuts().contains(&shortcut.normalize())
    }

    fn set_normalized_sidebar_shortcuts(&mut self, list: Vec<SidebarShortcut>) {
        if list.as_slice() == SidebarShortcut::DEFAULT_SHORTCUTS {
            self.prefs.sidebar_shortcuts = None;
        } else {
            self.prefs.sidebar_shortcuts = Some(list);
        }
    }

    pub fn pin_sidebar_shortcut(&mut self, shortcut: SidebarShortcut) -> bool {
        let shortcut = shortcut.normalize();
        let mut list = self.sidebar_shortcuts();
        if list.contains(&shortcut) {
            return false;
        }
        list.push(shortcut);
        self.set_normalized_sidebar_shortcuts(list);
        true
    }

    pub fn unpin_sidebar_shortcut(&mut self, shortcut: SidebarShortcut) -> bool {
        let shortcut = shortcut.normalize();
        // Keep at least Keys pinned so the user always retains a direct path back to the tree.
        if shortcut == SidebarShortcut::Keys {
            return false;
        }
        let mut list = self.sidebar_shortcuts();
        let len_before = list.len();
        list.retain(|item| *item != shortcut);
        if list.len() == len_before {
            return false;
        }
        self.set_normalized_sidebar_shortcuts(list);
        true
    }

    pub fn toggle_sidebar_shortcut(&mut self, shortcut: SidebarShortcut) -> bool {
        let shortcut = shortcut.normalize();
        if self.is_sidebar_shortcut_pinned(shortcut) {
            self.unpin_sidebar_shortcut(shortcut)
        } else {
            self.pin_sidebar_shortcut(shortcut)
        }
    }

    pub fn move_sidebar_shortcut_up(&mut self, shortcut: SidebarShortcut) -> bool {
        let visible = self.sidebar_shortcuts();
        self.move_sidebar_shortcut_up_among(shortcut, &visible)
    }

    pub fn move_sidebar_shortcut_down(&mut self, shortcut: SidebarShortcut) -> bool {
        let visible = self.sidebar_shortcuts();
        self.move_sidebar_shortcut_down_among(shortcut, &visible)
    }

    pub fn move_sidebar_shortcut_up_among(&mut self, shortcut: SidebarShortcut, visible: &[SidebarShortcut]) -> bool {
        let shortcut = shortcut.normalize();
        let mut list = self.sidebar_shortcuts();
        let Some(pos) = list.iter().position(|item| *item == shortcut) else {
            return false;
        };
        let Some(prev) = (0..pos).rev().find(|&idx| visible.contains(&list[idx])) else {
            return false;
        };
        list.swap(prev, pos);
        self.set_normalized_sidebar_shortcuts(list);
        true
    }

    pub fn move_sidebar_shortcut_down_among(&mut self, shortcut: SidebarShortcut, visible: &[SidebarShortcut]) -> bool {
        let shortcut = shortcut.normalize();
        let mut list = self.sidebar_shortcuts();
        let Some(pos) = list.iter().position(|item| *item == shortcut) else {
            return false;
        };
        let Some(next) = ((pos + 1)..list.len()).find(|&idx| visible.contains(&list[idx])) else {
            return false;
        };
        list.swap(pos, next);
        self.set_normalized_sidebar_shortcuts(list);
        true
    }

    pub fn reset_sidebar_shortcuts(&mut self) -> bool {
        if self.prefs.sidebar_shortcuts.is_none() {
            return false;
        }
        self.prefs.sidebar_shortcuts = None;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::isolate_config;
    use gpui::TestAppContext;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[test]
    fn row_density_defaults_to_comfortable_and_round_trips() {
        let mut state: ZedisAppState = toml::from_str("").expect("empty config");
        assert_eq!(state.row_density(), RowDensity::Comfortable);

        state.set_row_density(RowDensity::Compact);
        let written = toml::to_string(&state).expect("serialize");
        assert!(written.contains("row_density = \"compact\""), "{written}");

        let again: ZedisAppState = toml::from_str(&written).expect("deserialize");
        assert_eq!(again.row_density(), RowDensity::Compact);

        state.set_row_density(RowDensity::Comfortable);
        let written = toml::to_string(&state).expect("serialize");
        assert!(written.contains("row_density = \"comfortable\""), "{written}");
        let again: ZedisAppState = toml::from_str(&written).expect("deserialize");
        assert_eq!(again.row_density(), RowDensity::Comfortable);
    }

    #[gpui::test]
    fn apply_row_density_emits_global_event_only_on_change(cx: &mut TestAppContext) {
        isolate_config();
        let state = cx.new(|_| ZedisAppState::default());
        let events: Rc<RefCell<Vec<RowDensity>>> = Rc::default();
        let recorder = events.clone();
        let _sub = cx.update(|cx| {
            cx.subscribe(&state, move |_state, event: &GlobalEvent, _cx| {
                if let GlobalEvent::RowDensityChanged(density) = event {
                    recorder.borrow_mut().push(*density);
                }
            })
        });

        state.update(cx, |s, cx| s.apply_row_density(RowDensity::Comfortable, cx));
        assert!(events.borrow().is_empty());

        state.update(cx, |s, cx| s.apply_row_density(RowDensity::Compact, cx));
        assert_eq!(events.borrow().as_slice(), &[RowDensity::Compact]);

        state.update(cx, |s, cx| s.apply_row_density(RowDensity::Compact, cx));
        assert_eq!(events.borrow().len(), 1);
    }

    #[test]
    fn sidebar_shortcuts_pin_unpin_reorder_reset_and_skip_unknowns() {
        let mut state: ZedisAppState = toml::from_str("").expect("empty config");
        assert_eq!(state.sidebar_shortcuts(), SidebarShortcut::DEFAULT_SHORTCUTS.to_vec());
        assert!(!state.has_custom_sidebar_shortcuts());

        // Keys stays pinned.
        assert!(!state.unpin_sidebar_shortcut(SidebarShortcut::Keys));
        assert!(state.is_sidebar_shortcut_pinned(SidebarShortcut::Keys));

        // Pin Monitor and avoid duplicates.
        assert!(state.pin_sidebar_shortcut(SidebarShortcut::Panel(ServerView::Monitor)));
        assert!(!state.pin_sidebar_shortcut(SidebarShortcut::Panel(ServerView::Monitor)));
        assert!(state.is_sidebar_shortcut_pinned(SidebarShortcut::Panel(ServerView::Monitor)));
        assert!(state.has_custom_sidebar_shortcuts());

        // Move Monitor up and down.
        assert!(state.move_sidebar_shortcut_up(SidebarShortcut::Panel(ServerView::Monitor)));
        let list = state.sidebar_shortcuts();
        assert_eq!(list[list.len() - 2], SidebarShortcut::Panel(ServerView::Monitor));
        assert!(state.move_sidebar_shortcut_down(SidebarShortcut::Panel(ServerView::Monitor)));
        assert_eq!(
            state.sidebar_shortcuts().last().copied(),
            Some(SidebarShortcut::Panel(ServerView::Monitor))
        );

        // Unpin Clients and round-trip through TOML.
        assert!(state.unpin_sidebar_shortcut(SidebarShortcut::Panel(ServerView::Clients)));
        let written = toml::to_string(&state).expect("serialize");
        let reparsed: ZedisAppState = toml::from_str(&written).expect("deserialize");
        assert_eq!(reparsed.sidebar_shortcuts(), state.sidebar_shortcuts());

        // Unknown variants in TOML are skipped gracefully.
        let with_unknown: ZedisAppState =
            toml::from_str("sidebar_shortcuts = [\"keys\", \"future_panel\", \"metrics\", \"keys\"]")
                .expect("skip unknown variants");
        assert_eq!(
            with_unknown.sidebar_shortcuts(),
            vec![SidebarShortcut::Keys, SidebarShortcut::Panel(ServerView::Metrics)]
        );

        // Reset restores defaults.
        assert!(state.reset_sidebar_shortcuts());
        assert_eq!(state.sidebar_shortcuts(), SidebarShortcut::DEFAULT_SHORTCUTS.to_vec());
        assert!(!state.has_custom_sidebar_shortcuts());
    }

    #[gpui::test]
    fn switching_server_view_records_local_panel_usage(cx: &mut TestAppContext) {
        isolate_config();
        let state = cx.new(|_| ZedisAppState::default());

        state.update(cx, |s, cx| s.connect_server("srv-panel-usage".to_string(), 0, cx));
        cx.run_until_parked();
        state.update(cx, |s, cx| s.toggle_view(ServerView::Monitor, cx));
        cx.run_until_parked();
        state.update(cx, |s, cx| s.toggle_view(ServerView::Monitor, cx));
        cx.run_until_parked();

        let monitor = zedis_db::PanelUsageManager::get("monitor").expect("monitor recorded");
        assert!(monitor.open_count >= 1);
        let editor = zedis_db::PanelUsageManager::get("editor").expect("editor recorded");
        assert!(editor.open_count >= 2);
    }

    #[test]
    fn show_own_preferences_default_false_and_round_trip() {
        let mut state: ZedisAppState = toml::from_str("").expect("empty config");
        assert!(!state.slowlog_show_own_commands());
        assert!(!state.clients_show_own());

        state.set_slowlog_show_own_commands(true);
        state.set_clients_show_own(true);
        let written = toml::to_string(&state).expect("serialize");
        let reparsed: ZedisAppState = toml::from_str(&written).expect("deserialize");
        assert!(reparsed.slowlog_show_own_commands());
        assert!(reparsed.clients_show_own());
    }
}
