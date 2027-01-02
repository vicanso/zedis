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

//! Centralized metadata and availability gates for every `Server tool` panel
//! and action across the status-bar Tools menu, sidebar shortcuts, and the
//! `⌘K` command palette.

use super::{ServerToolsAction, ServerView};
use crate::connection::{CommandStatus, ServerCommand, ServerFeatures, floors};
use crate::helpers::saves_files;
use crate::states::{
    ZedisGlobalStore, ZedisServerState, command_status_label, i18n_acl, i18n_clients_manager, i18n_command_palette,
    i18n_common, i18n_config_editor, i18n_features, i18n_functions, i18n_hotkeys, i18n_keyspace_notifications,
    i18n_lua_scripts, i18n_memory_analysis, i18n_metrics, i18n_monitor, i18n_persistence, i18n_pubsub_editor,
    i18n_search, i18n_slowlog_editor, i18n_status_bar, i18n_timeseries, i18n_topology, i18n_trash, i18n_troubleshoot,
    i18n_value_search,
};
use gpui::{App, SharedString};
use gpui_kit::assets::IconName;
use rust_i18n::t;
use std::sync::Arc;

impl ServerToolsAction {
    /// Route panel opened by this action, or `None` for dialogs, windows,
    /// confirms, and mode toggles handled directly by the root action handler.
    pub const fn server_view(self) -> Option<ServerView> {
        Some(match self {
            Self::Metrics => ServerView::Metrics,
            Self::MemoryAnalysis => ServerView::MemoryAnalysis,
            Self::Clients => ServerView::Clients,
            Self::Slowlog => ServerView::Slowlog,
            Self::Monitor => ServerView::Monitor,
            Self::Config => ServerView::Config,
            Self::Acl => ServerView::Acl,
            Self::Search => ServerView::Search,
            Self::Functions => ServerView::Functions,
            Self::LuaScripts => ServerView::LuaScripts,
            Self::Persistence => ServerView::Persistence,
            Self::KeyspaceNotifications => ServerView::KeyspaceNotifications,
            Self::Topology => ServerView::Topology,
            Self::Hotkeys => ServerView::Hotkeys,
            Self::ValueSearch => ServerView::ValueSearch,
            Self::TimeSeriesExplorer => ServerView::TimeSeriesExplorer,
            Self::Pubsub => ServerView::Pubsub,
            Self::Trash
            | Self::ImportKeys
            | Self::ExportKeys
            | Self::CompareKeys
            | Self::FlushDb
            | Self::FlushAll
            | Self::Capabilities
            | Self::TroubleshootingReport => return None,
        })
    }
}

impl ServerView {
    /// Tools action corresponding to this route panel (`Editor` has none).
    pub const fn tool_action(self) -> Option<ServerToolsAction> {
        Some(match self {
            Self::Editor => return None,
            Self::Metrics => ServerToolsAction::Metrics,
            Self::Slowlog => ServerToolsAction::Slowlog,
            Self::MemoryAnalysis => ServerToolsAction::MemoryAnalysis,
            Self::Clients => ServerToolsAction::Clients,
            Self::Monitor => ServerToolsAction::Monitor,
            Self::Config => ServerToolsAction::Config,
            Self::Acl => ServerToolsAction::Acl,
            Self::Search => ServerToolsAction::Search,
            Self::Functions => ServerToolsAction::Functions,
            Self::LuaScripts => ServerToolsAction::LuaScripts,
            Self::Persistence => ServerToolsAction::Persistence,
            Self::KeyspaceNotifications => ServerToolsAction::KeyspaceNotifications,
            Self::Topology => ServerToolsAction::Topology,
            Self::Hotkeys => ServerToolsAction::Hotkeys,
            Self::ValueSearch => ServerToolsAction::ValueSearch,
            Self::TimeSeriesExplorer => ServerToolsAction::TimeSeriesExplorer,
            Self::Pubsub => ServerToolsAction::Pubsub,
        })
    }
}

/// Purpose groups in the status bar and sidebar `Tools` dropdown menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolGroup {
    Observability,
    Scripting,
    Data,
    Admin,
}

impl ToolGroup {
    pub const ALL: [ToolGroup; 4] = [Self::Observability, Self::Scripting, Self::Data, Self::Admin];

    pub const fn icon(self) -> IconName {
        match self {
            Self::Observability => IconName::ChartPie,
            Self::Scripting => IconName::Braces,
            Self::Data => IconName::Database,
            Self::Admin => IconName::Settings,
        }
    }

    pub fn label(self, cx: &App) -> SharedString {
        let key = match self {
            Self::Observability => "group_observability",
            Self::Scripting => "group_scripting",
            Self::Data => "group_data",
            Self::Admin => "group_admin",
        };
        i18n_status_bar(cx, key)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolMenuPlacement {
    Group(ToolGroup),
    TopLevel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CapabilityGate {
    None,
    Search,
    Acl,
    Functions,
    Topology,
    Hotkeys,
    TimeSeries,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BuildGate {
    None,
    SavesFiles,
}

struct ToolSpec {
    action: ServerToolsAction,
    placement: ToolMenuPlacement,
    icon: IconName,
    sidebar_id: Option<&'static str>,
    menu_label: fn(&App) -> SharedString,
    palette_cmd_key: Option<&'static str>,
    palette_keywords: Option<fn(&App) -> SharedString>,
    in_command_palette: bool,
    capability_gate: CapabilityGate,
    build_gate: BuildGate,
    requires_write: bool,
    danger: bool,
    separator_before: bool,
    required_commands: &'static [ServerCommand],
}

fn capabilities_menu_base_label(cx: &App) -> SharedString {
    format!("{}…", i18n_features(cx, "dialog_title")).into()
}

const fn view_entry(
    action: ServerToolsAction,
    placement: ToolMenuPlacement,
    icon: IconName,
    sidebar_id: &'static str,
    menu_label: fn(&App) -> SharedString,
    palette_cmd_key: &'static str,
    capability_gate: CapabilityGate,
) -> ToolSpec {
    let required_commands = match action.server_view() {
        Some(view) => view.required_commands(),
        None => &[],
    };
    ToolSpec {
        action,
        placement,
        icon,
        sidebar_id: Some(sidebar_id),
        menu_label,
        palette_cmd_key: Some(palette_cmd_key),
        palette_keywords: None,
        in_command_palette: true,
        capability_gate,
        build_gate: BuildGate::None,
        requires_write: false,
        danger: false,
        separator_before: false,
        required_commands,
    }
}

const TOOL_CATALOG: &[ToolSpec] = &[
    // Observability
    view_entry(
        ServerToolsAction::Metrics,
        ToolMenuPlacement::Group(ToolGroup::Observability),
        IconName::Activity,
        "sidebar-tool-metrics",
        |cx| i18n_metrics(cx, "title"),
        "cmd_metrics",
        CapabilityGate::None,
    ),
    view_entry(
        ServerToolsAction::MemoryAnalysis,
        ToolMenuPlacement::Group(ToolGroup::Observability),
        IconName::MemoryStick,
        "sidebar-tool-memory",
        |cx| i18n_memory_analysis(cx, "title"),
        "cmd_memory",
        CapabilityGate::None,
    ),
    view_entry(
        ServerToolsAction::Clients,
        ToolMenuPlacement::Group(ToolGroup::Observability),
        IconName::Users,
        "sidebar-tool-clients",
        |cx| i18n_clients_manager(cx, "title"),
        "cmd_clients",
        CapabilityGate::None,
    ),
    view_entry(
        ServerToolsAction::Slowlog,
        ToolMenuPlacement::Group(ToolGroup::Observability),
        IconName::Snail,
        "sidebar-tool-slowlog",
        |cx| i18n_slowlog_editor(cx, "panel_title"),
        "cmd_performance",
        CapabilityGate::None,
    ),
    view_entry(
        ServerToolsAction::Monitor,
        ToolMenuPlacement::Group(ToolGroup::Observability),
        IconName::Radar,
        "sidebar-tool-monitor",
        |cx| i18n_monitor(cx, "title"),
        "cmd_monitor",
        CapabilityGate::None,
    ),
    view_entry(
        ServerToolsAction::Hotkeys,
        ToolMenuPlacement::Group(ToolGroup::Observability),
        IconName::Flame,
        "sidebar-tool-hotkeys",
        |cx| i18n_hotkeys(cx, "title"),
        "cmd_hotkeys",
        CapabilityGate::Hotkeys,
    ),
    view_entry(
        ServerToolsAction::KeyspaceNotifications,
        ToolMenuPlacement::Group(ToolGroup::Observability),
        IconName::BellRing,
        "sidebar-tool-keyspace-notifications",
        |cx| i18n_keyspace_notifications(cx, "title"),
        "cmd_keyspace_notifications",
        CapabilityGate::None,
    ),
    view_entry(
        ServerToolsAction::TimeSeriesExplorer,
        ToolMenuPlacement::Group(ToolGroup::Observability),
        IconName::ChartLine,
        "sidebar-tool-timeseries",
        |cx| i18n_timeseries(cx, "explorer_title"),
        "cmd_timeseries_explorer",
        CapabilityGate::TimeSeries,
    ),
    view_entry(
        ServerToolsAction::Pubsub,
        ToolMenuPlacement::Group(ToolGroup::Observability),
        IconName::Rss,
        "sidebar-tool-pubsub",
        |cx| i18n_pubsub_editor(cx, "title"),
        "cmd_pubsub",
        CapabilityGate::None,
    ),
    // Query & scripting
    view_entry(
        ServerToolsAction::ValueSearch,
        ToolMenuPlacement::Group(ToolGroup::Scripting),
        IconName::FileSearch,
        "sidebar-tool-value-search",
        |cx| i18n_value_search(cx, "title"),
        "cmd_value_search",
        CapabilityGate::None,
    ),
    view_entry(
        ServerToolsAction::Search,
        ToolMenuPlacement::Group(ToolGroup::Scripting),
        IconName::Search,
        "sidebar-tool-search",
        |cx| i18n_search(cx, "title"),
        "cmd_search",
        CapabilityGate::Search,
    ),
    view_entry(
        ServerToolsAction::Functions,
        ToolMenuPlacement::Group(ToolGroup::Scripting),
        IconName::Asterisk,
        "sidebar-tool-functions",
        |cx| i18n_functions(cx, "title"),
        "cmd_functions",
        CapabilityGate::Functions,
    ),
    view_entry(
        ServerToolsAction::LuaScripts,
        ToolMenuPlacement::Group(ToolGroup::Scripting),
        IconName::FileCode,
        "sidebar-tool-lua-scripts",
        |cx| i18n_lua_scripts(cx, "title"),
        "cmd_lua_scripts",
        CapabilityGate::None,
    ),
    // Keys & data
    ToolSpec {
        action: ServerToolsAction::Trash,
        placement: ToolMenuPlacement::Group(ToolGroup::Data),
        icon: IconName::FileXCorner,
        sidebar_id: None,
        menu_label: |cx| i18n_trash(cx, "menu"),
        palette_cmd_key: None,
        palette_keywords: Some(|cx| i18n_command_palette(cx, "recycle_bin_keywords")),
        in_command_palette: true,
        capability_gate: CapabilityGate::None,
        build_gate: BuildGate::None,
        requires_write: false,
        danger: false,
        separator_before: false,
        required_commands: &[],
    },
    ToolSpec {
        action: ServerToolsAction::ImportKeys,
        placement: ToolMenuPlacement::Group(ToolGroup::Data),
        icon: IconName::Upload,
        sidebar_id: None,
        menu_label: |cx| i18n_status_bar(cx, "import_keys_menu"),
        palette_cmd_key: None,
        palette_keywords: None,
        in_command_palette: true,
        capability_gate: CapabilityGate::None,
        build_gate: BuildGate::None,
        requires_write: true,
        danger: false,
        separator_before: false,
        required_commands: &[],
    },
    ToolSpec {
        action: ServerToolsAction::ExportKeys,
        placement: ToolMenuPlacement::Group(ToolGroup::Data),
        icon: IconName::Download,
        sidebar_id: None,
        menu_label: |cx| i18n_status_bar(cx, "export_keys_menu"),
        palette_cmd_key: None,
        palette_keywords: None,
        in_command_palette: true,
        capability_gate: CapabilityGate::None,
        build_gate: BuildGate::SavesFiles,
        requires_write: false,
        danger: false,
        separator_before: false,
        required_commands: &[],
    },
    ToolSpec {
        action: ServerToolsAction::CompareKeys,
        placement: ToolMenuPlacement::Group(ToolGroup::Data),
        icon: IconName::GitCompareArrows,
        sidebar_id: None,
        menu_label: |cx| i18n_status_bar(cx, "compare_keys_menu"),
        palette_cmd_key: None,
        palette_keywords: None,
        in_command_palette: true,
        capability_gate: CapabilityGate::None,
        build_gate: BuildGate::None,
        requires_write: false,
        danger: false,
        separator_before: false,
        required_commands: &[],
    },
    // Administration
    view_entry(
        ServerToolsAction::Config,
        ToolMenuPlacement::Group(ToolGroup::Admin),
        IconName::Settings,
        "sidebar-tool-config",
        |cx| i18n_config_editor(cx, "title"),
        "cmd_config",
        CapabilityGate::None,
    ),
    view_entry(
        ServerToolsAction::Acl,
        ToolMenuPlacement::Group(ToolGroup::Admin),
        IconName::CircleUser,
        "sidebar-tool-acl",
        |cx| i18n_acl(cx, "title"),
        "cmd_acl",
        CapabilityGate::Acl,
    ),
    view_entry(
        ServerToolsAction::Persistence,
        ToolMenuPlacement::Group(ToolGroup::Admin),
        IconName::HardDrive,
        "sidebar-tool-persistence",
        |cx| i18n_persistence(cx, "title"),
        "cmd_persistence",
        CapabilityGate::None,
    ),
    ToolSpec {
        action: ServerToolsAction::FlushDb,
        placement: ToolMenuPlacement::Group(ToolGroup::Admin),
        icon: IconName::Eraser,
        sidebar_id: None,
        menu_label: |cx| i18n_status_bar(cx, "flush_db_menu"),
        palette_cmd_key: None,
        palette_keywords: None,
        in_command_palette: false,
        capability_gate: CapabilityGate::None,
        build_gate: BuildGate::None,
        requires_write: true,
        danger: true,
        separator_before: true,
        required_commands: &[ServerCommand::FlushDb],
    },
    ToolSpec {
        action: ServerToolsAction::FlushAll,
        placement: ToolMenuPlacement::Group(ToolGroup::Admin),
        icon: IconName::DatabaseZap,
        sidebar_id: None,
        menu_label: |cx| i18n_status_bar(cx, "flush_all_menu"),
        palette_cmd_key: None,
        palette_keywords: None,
        in_command_palette: false,
        capability_gate: CapabilityGate::None,
        build_gate: BuildGate::None,
        requires_write: true,
        danger: true,
        separator_before: false,
        required_commands: &[ServerCommand::FlushAll],
    },
    // Top-level entries
    view_entry(
        ServerToolsAction::Topology,
        ToolMenuPlacement::TopLevel,
        IconName::Network,
        "sidebar-tool-topology",
        |cx| i18n_topology(cx, "title"),
        "cmd_topology",
        CapabilityGate::Topology,
    ),
    ToolSpec {
        action: ServerToolsAction::Capabilities,
        placement: ToolMenuPlacement::TopLevel,
        icon: IconName::ListCheck,
        sidebar_id: None,
        menu_label: capabilities_menu_base_label,
        palette_cmd_key: None,
        palette_keywords: None,
        in_command_palette: true,
        capability_gate: CapabilityGate::None,
        build_gate: BuildGate::None,
        requires_write: false,
        danger: false,
        separator_before: false,
        required_commands: &[],
    },
    ToolSpec {
        action: ServerToolsAction::TroubleshootingReport,
        placement: ToolMenuPlacement::TopLevel,
        icon: IconName::FileText,
        sidebar_id: None,
        menu_label: |cx| i18n_troubleshoot(cx, "menu"),
        palette_cmd_key: None,
        palette_keywords: Some(|cx| i18n_troubleshoot(cx, "keywords")),
        in_command_palette: true,
        capability_gate: CapabilityGate::None,
        build_gate: BuildGate::None,
        requires_write: false,
        danger: false,
        separator_before: false,
        required_commands: &[],
    },
];

/// Palette display order for navigation views when `query` is filtering or empty.
const PALETTE_VIEWS: &[ServerView] = &[
    ServerView::Editor,
    ServerView::Metrics,
    ServerView::Slowlog,
    ServerView::MemoryAnalysis,
    ServerView::Clients,
    ServerView::Monitor,
    ServerView::Hotkeys,
    ServerView::TimeSeriesExplorer,
    ServerView::Persistence,
    ServerView::KeyspaceNotifications,
    ServerView::Pubsub,
    ServerView::Topology,
    ServerView::Config,
    ServerView::Acl,
    ServerView::ValueSearch,
    ServerView::Search,
    ServerView::Functions,
    ServerView::LuaScripts,
];

/// Snapshot of everything needed to evaluate tool availability across all UI surfaces.
#[derive(Clone, Default)]
pub struct ToolGateSnapshot {
    pub has_server_state: bool,
    pub facts_loaded: bool,
    pub supports_search: bool,
    pub supports_acl: bool,
    pub supports_functions: bool,
    pub supports_topology: bool,
    pub supports_hotkeys: bool,
    pub supports_timeseries: bool,
    pub readonly: bool,
    pub write_locked: bool,
    pub strict_readonly: bool,
    pub features: Arc<ServerFeatures>,
}

impl ToolGateSnapshot {
    pub fn from_server_state(state: &ZedisServerState) -> Self {
        Self {
            has_server_state: true,
            facts_loaded: !state.version().is_empty(),
            supports_search: state.supports_search(),
            supports_acl: state.supports_acl(),
            supports_functions: state.supports_functions(),
            supports_topology: state.supports_topology(),
            supports_hotkeys: state.supports(floors::HOTKEYS),
            supports_timeseries: state.supports_timeseries(),
            readonly: state.readonly(),
            write_locked: state.is_write_locked(),
            strict_readonly: state.is_strict_readonly(),
            features: state.features(),
        }
    }

    #[cfg(test)]
    pub fn optimistic_for_features(features: Arc<ServerFeatures>, readonly: bool) -> Self {
        Self {
            has_server_state: true,
            facts_loaded: true,
            supports_search: true,
            supports_acl: true,
            supports_functions: true,
            supports_topology: true,
            supports_hotkeys: true,
            supports_timeseries: true,
            readonly,
            write_locked: false,
            strict_readonly: false,
            features,
        }
    }
}

/// Unified availability result for a server tool or route panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolVerdict {
    Hidden,
    Enabled,
    Disabled {
        reason: SharedString,
        denied_command: Option<(ServerCommand, CommandStatus)>,
    },
}

impl ToolVerdict {
    /// Hint shown in the `⌘K` palette, or `None` when the entry should be omitted.
    pub fn palette_hint(&self, cx: &App) -> Option<SharedString> {
        match self {
            Self::Hidden => None,
            Self::Enabled => Some(SharedString::default()),
            Self::Disabled {
                denied_command: Some((cmd, status)),
                ..
            } => Some(command_status_label(cx, *cmd, *status)),
            Self::Disabled {
                denied_command: None, ..
            } => None,
        }
    }
}

/// Pre-resolved entry for the status bar / sidebar `Tools` dropdown menu.
pub struct MenuToolEntry {
    pub label: SharedString,
    pub icon: IconName,
    pub action: ServerToolsAction,
    pub disabled: bool,
    pub danger: bool,
    pub separator_before: bool,
}

/// Pre-resolved sidebar shortcut descriptor for a tool panel.
pub struct SidebarPanelMeta {
    pub id: &'static str,
    pub icon: IconName,
    pub label: SharedString,
}

/// Pre-resolved entry for a route view in the `⌘K` command palette.
pub struct PaletteViewEntry {
    pub view: ServerView,
    pub cmd_key: &'static str,
}

/// Pre-resolved entry for a non-route server tool action in the `⌘K` command palette.
pub struct PaletteActionEntry {
    pub action: ServerToolsAction,
    pub label: SharedString,
    pub search: String,
}

pub struct ToolCatalog;

impl ToolCatalog {
    fn view_spec(view: ServerView) -> Option<&'static ToolSpec> {
        let action = view.tool_action()?;
        Self::action_spec(action)
    }

    fn action_spec(action: ServerToolsAction) -> Option<&'static ToolSpec> {
        TOOL_CATALOG.iter().find(|spec| spec.action == action)
    }

    fn evaluate_spec(spec: &ToolSpec, gates: &ToolGateSnapshot, cx: &App) -> ToolVerdict {
        if spec.action.server_view().is_some_and(|view| !view.in_this_build()) {
            return ToolVerdict::Hidden;
        }
        match spec.build_gate {
            BuildGate::None => {}
            BuildGate::SavesFiles if !saves_files() => return ToolVerdict::Hidden,
            BuildGate::SavesFiles => {}
        }
        if gates.has_server_state {
            let cap_ok = match spec.capability_gate {
                CapabilityGate::None => true,
                CapabilityGate::Search => gates.supports_search,
                CapabilityGate::Acl => gates.supports_acl,
                CapabilityGate::Functions => gates.supports_functions,
                CapabilityGate::Topology => gates.supports_topology,
                CapabilityGate::Hotkeys => !gates.facts_loaded || gates.supports_hotkeys,
                CapabilityGate::TimeSeries => !gates.facts_loaded || gates.supports_timeseries,
            };
            if !cap_ok {
                return ToolVerdict::Hidden;
            }
        }
        let mut denied: Option<(ServerCommand, CommandStatus)> = None;
        for &cmd in spec.required_commands {
            let status = gates.features.status(cmd);
            if status == CommandStatus::Missing {
                return ToolVerdict::Hidden;
            }
            if !status.is_usable() && denied.is_none() {
                denied = Some((cmd, status));
            }
        }
        // Access lock wins the wording: it tells the user whether they can
        // toggle/unlock it or if strict read-only refuses writes.
        if spec.requires_write && gates.readonly {
            let reason_key = if gates.write_locked {
                "disable_when_write_locked"
            } else if gates.strict_readonly {
                "strict_readonly_locked"
            } else {
                "disable_in_readonly"
            };
            return ToolVerdict::Disabled {
                reason: i18n_common(cx, reason_key),
                denied_command: denied,
            };
        }
        if let Some((cmd, status)) = denied {
            let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
            return ToolVerdict::Disabled {
                reason: t!("features.menu_suffix", command = cmd.label(), locale = locale)
                    .to_string()
                    .into(),
                denied_command: Some((cmd, status)),
            };
        }
        ToolVerdict::Enabled
    }

    pub fn view_verdict(view: ServerView, gates: &ToolGateSnapshot, cx: &App) -> ToolVerdict {
        if view == ServerView::Editor {
            return if view.in_this_build() {
                ToolVerdict::Enabled
            } else {
                ToolVerdict::Hidden
            };
        }
        let Some(spec) = Self::view_spec(view) else {
            return ToolVerdict::Hidden;
        };
        Self::evaluate_spec(spec, gates, cx)
    }

    pub fn action_verdict(action: ServerToolsAction, gates: &ToolGateSnapshot, cx: &App) -> ToolVerdict {
        let Some(spec) = Self::action_spec(action) else {
            return ToolVerdict::Hidden;
        };
        Self::evaluate_spec(spec, gates, cx)
    }

    pub fn sidebar_meta(view: ServerView, cx: &App) -> Option<SidebarPanelMeta> {
        let spec = Self::view_spec(view)?;
        Some(SidebarPanelMeta {
            id: spec.sidebar_id?,
            icon: spec.icon,
            label: (spec.menu_label)(cx),
        })
    }

    fn build_menu_entry(spec: &ToolSpec, gates: &ToolGateSnapshot, cx: &App) -> Option<MenuToolEntry> {
        let reason = match Self::evaluate_spec(spec, gates, cx) {
            ToolVerdict::Hidden => return None,
            ToolVerdict::Enabled => None,
            ToolVerdict::Disabled { reason, .. } => Some(reason),
        };
        let mut label = (spec.menu_label)(cx);
        if spec.action == ServerToolsAction::Capabilities {
            let unusable = gates.features.unusable().len();
            if unusable > 0 {
                let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
                label = format!(
                    "{label}  ·  {}",
                    t!("status_bar.capabilities_limited", count = unusable, locale = &locale)
                )
                .into();
            }
        } else if let Some(reason) = &reason {
            label = format!("{label}  ·  {reason}").into();
        }
        Some(MenuToolEntry {
            label,
            icon: spec.icon,
            action: spec.action,
            disabled: reason.is_some(),
            danger: spec.danger,
            separator_before: spec.separator_before,
        })
    }

    pub fn menu_groups(gates: &ToolGateSnapshot, cx: &App) -> Vec<(ToolGroup, Vec<MenuToolEntry>)> {
        ToolGroup::ALL
            .into_iter()
            .filter_map(|group| {
                let entries: Vec<MenuToolEntry> = TOOL_CATALOG
                    .iter()
                    .filter(|spec| spec.placement == ToolMenuPlacement::Group(group))
                    .filter_map(|spec| Self::build_menu_entry(spec, gates, cx))
                    .collect();
                (!entries.is_empty()).then_some((group, entries))
            })
            .collect()
    }

    pub fn menu_top_level(gates: &ToolGateSnapshot, cx: &App) -> Vec<MenuToolEntry> {
        TOOL_CATALOG
            .iter()
            .filter(|spec| spec.placement == ToolMenuPlacement::TopLevel)
            .filter_map(|spec| Self::build_menu_entry(spec, gates, cx))
            .collect()
    }

    pub fn palette_views() -> Vec<PaletteViewEntry> {
        PALETTE_VIEWS
            .iter()
            .copied()
            .map(|view| {
                let cmd_key = match view {
                    ServerView::Editor => "cmd_editor",
                    other => Self::view_spec(other)
                        .and_then(|spec| spec.palette_cmd_key)
                        .unwrap_or("cmd_editor"),
                };
                PaletteViewEntry { view, cmd_key }
            })
            .collect()
    }

    pub fn palette_actions(gates: &ToolGateSnapshot, cx: &App) -> Vec<PaletteActionEntry> {
        TOOL_CATALOG
            .iter()
            .filter(|spec| spec.in_command_palette && spec.action.server_view().is_none())
            .filter(|spec| Self::evaluate_spec(spec, gates, cx) == ToolVerdict::Enabled)
            .map(|spec| {
                let label = (spec.menu_label)(cx);
                let search = match spec.palette_keywords {
                    Some(kw) => format!("{label} {}", kw(cx)),
                    None => label.to_string(),
                };
                PaletteActionEntry {
                    action: spec.action,
                    label,
                    search,
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::init_ui;
    use gpui::TestAppContext;

    #[gpui::test]
    fn catalog_gates_enforce_floor_module_command_and_readonly_parity(cx: &mut TestAppContext) {
        init_ui(cx);
        let mut features = ServerFeatures::default();
        // HotkeysGet stays optimistic until probed (`probed == false`), yet
        // pre-8.6 floor hides Hotkeys immediately once server facts load.
        features.set(ServerCommand::SlowlogGet, CommandStatus::Missing);
        features.set(ServerCommand::ClientList, CommandStatus::Denied);
        let gates = ToolGateSnapshot {
            has_server_state: true,
            facts_loaded: true,
            supports_search: false,
            supports_acl: true,
            supports_functions: true,
            supports_topology: true,
            supports_hotkeys: false,
            supports_timeseries: false,
            readonly: true,
            write_locked: false,
            strict_readonly: false,
            features: Arc::new(features),
        };

        cx.update(|cx| {
            // Version floor & module gates hide Hotkeys and TimeSeriesExplorer pre-probe.
            assert_eq!(
                ToolCatalog::view_verdict(ServerView::Hotkeys, &gates, cx),
                ToolVerdict::Hidden
            );
            assert_eq!(
                ToolCatalog::view_verdict(ServerView::TimeSeriesExplorer, &gates, cx),
                ToolVerdict::Hidden
            );
            // Missing command hides completely across menu and palette.
            let slowlog = ToolCatalog::view_verdict(ServerView::Slowlog, &gates, cx);
            assert_eq!(slowlog, ToolVerdict::Hidden);
            assert_eq!(slowlog.palette_hint(cx), None);

            // Denied command disables in menu/sidebar and carries a hint in ⌘K.
            let clients = ToolCatalog::view_verdict(ServerView::Clients, &gates, cx);
            assert!(matches!(
                clients,
                ToolVerdict::Disabled {
                    denied_command: Some((ServerCommand::ClientList, CommandStatus::Denied)),
                    ..
                }
            ));
            assert!(clients.palette_hint(cx).is_some_and(|h| !h.is_empty()));

            // ImportKeys is disabled in readonly menu and omitted in readonly ⌘K,
            // while enabled in both when writable.
            let import_ro = ToolCatalog::action_verdict(ServerToolsAction::ImportKeys, &gates, cx);
            assert!(matches!(
                import_ro,
                ToolVerdict::Disabled {
                    denied_command: None,
                    ..
                }
            ));
            assert_eq!(import_ro.palette_hint(cx), None);

            let writable = ToolGateSnapshot {
                supports_hotkeys: true,
                supports_timeseries: true,
                readonly: false,
                ..gates.clone()
            };
            assert_eq!(
                ToolCatalog::view_verdict(ServerView::Hotkeys, &writable, cx),
                ToolVerdict::Enabled
            );
            assert_eq!(
                ToolCatalog::view_verdict(ServerView::TimeSeriesExplorer, &writable, cx),
                ToolVerdict::Enabled
            );
            assert_eq!(
                ToolCatalog::action_verdict(ServerToolsAction::ImportKeys, &writable, cx),
                ToolVerdict::Enabled
            );
            assert!(
                ToolCatalog::palette_actions(&writable, cx)
                    .iter()
                    .any(|item| item.action == ServerToolsAction::ImportKeys)
            );
            assert!(
                !ToolCatalog::palette_actions(&gates, cx)
                    .iter()
                    .any(|item| item.action == ServerToolsAction::ImportKeys)
            );

            // Write-locked vs strict read-only reasons are distinct from manual readonly.
            let locked_gates = ToolGateSnapshot {
                write_locked: true,
                strict_readonly: false,
                ..gates.clone()
            };
            assert_eq!(
                ToolCatalog::action_verdict(ServerToolsAction::ImportKeys, &locked_gates, cx),
                ToolVerdict::Disabled {
                    reason: i18n_common(cx, "disable_when_write_locked"),
                    denied_command: None,
                }
            );
            let strict_gates = ToolGateSnapshot {
                write_locked: false,
                strict_readonly: true,
                ..gates.clone()
            };
            assert_eq!(
                ToolCatalog::action_verdict(ServerToolsAction::ImportKeys, &strict_gates, cx),
                ToolVerdict::Disabled {
                    reason: i18n_common(cx, "strict_readonly_locked"),
                    denied_command: None,
                }
            );

            // Admin submenu puts a separator before FlushDb when preceding items exist.
            let groups = ToolCatalog::menu_groups(&writable, cx);
            let (_, admin_entries) = groups
                .iter()
                .find(|(group, _)| *group == ToolGroup::Admin)
                .expect("admin group present");
            let flush_ix = admin_entries
                .iter()
                .position(|entry| entry.action == ServerToolsAction::FlushDb)
                .expect("FlushDb present");
            assert!(flush_ix > 0);
            assert!(admin_entries[flush_ix].separator_before);
        });
    }

    #[test]
    fn sidebar_tool_icons_are_all_distinct() {
        use std::collections::HashSet;

        let mut seen = HashSet::from([IconName::KeyRound, IconName::SquareTerminal]);
        for spec in TOOL_CATALOG.iter().filter(|spec| spec.sidebar_id.is_some()) {
            assert!(
                seen.insert(spec.icon),
                "duplicate sidebar icon {:?} on {:?}",
                spec.icon,
                spec.action
            );
        }
    }
}
