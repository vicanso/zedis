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

//! Where the app is: the top-level [`Route`] and, inside a server, the
//! [`ServerView`] panel — with their names, icons and the commands a panel
//! cannot do without.

use super::*;
use crate::connection::ServerCommand;

/// Top-level navigation target — the runtime single source of truth for
/// "where am I", including the active connection: a connection-scoped page is
/// only representable together with its `(id, db)`. App-scoped pages
/// (`Home` / `Settings` / `Protos` / `Scripts`) stand alone.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum Route {
    #[default]
    Home,
    Settings,
    Protos,
    Scripts,
    Server {
        id: SharedString,
        db: usize,
        view: ServerView,
    },
}

/// Active sub-tab inside [`ServerView::Metrics`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MetricsTab {
    #[default]
    Overview,
    CommandStats,
    RawInfo,
}

/// A connection-scoped page, rendered against the active `selected_server`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ServerView {
    #[default]
    Editor,
    Metrics,
    Slowlog,
    MemoryAnalysis,
    Clients,
    Monitor,
    Config,
    Acl,
    Search,
    Functions,
    LuaScripts,
    Persistence,
    KeyspaceNotifications,
    Pubsub,
    Topology,
    /// `HOTKEYS` tracking (Redis 8.6) — top keys by CPU time / network bytes.
    Hotkeys,
    ValueSearch,
    /// `TS.MRANGE` explorer — many time series at once, selected by label
    /// rather than by key. The single-key chart answers "what did this do";
    /// this answers "what did all of these do", which is the question a
    /// label-organised series set exists for.
    TimeSeriesExplorer,
}

impl Route {
    /// Stable lowercase name used for persistence (and, later, deep links).
    pub fn as_str(&self) -> &'static str {
        match self {
            Route::Home => "home",
            Route::Settings => "settings",
            Route::Protos => "protos",
            Route::Scripts => "scripts",
            Route::Server { view, .. } => view.as_str(),
        }
    }
    /// Parse an app-level route name (case-insensitive). Connection-scoped
    /// names go through `ServerView::from_name` instead — they can't stand
    /// alone as a `Route` without an `(id, db)`.
    pub fn app_from_name(s: &str) -> Option<Route> {
        Some(match s.trim().to_ascii_lowercase().as_str() {
            "home" => Route::Home,
            "settings" => Route::Settings,
            "protos" => Route::Protos,
            "scripts" => Route::Scripts,
            _ => return None,
        })
    }
    /// The connection-scoped view, if this is a server route.
    pub fn server_view(&self) -> Option<ServerView> {
        match self {
            Route::Server { view, .. } => Some(*view),
            _ => None,
        }
    }
    /// The `(id, db)` this route renders against, if it is a server route.
    pub fn server(&self) -> Option<(SharedString, usize)> {
        match self {
            Route::Server { id, db, .. } => Some((id.clone(), *db)),
            _ => None,
        }
    }
    pub fn is_server(&self) -> bool {
        matches!(self, Route::Server { .. })
    }
}

impl ServerView {
    /// Stable lowercase name (matches the lowercased legacy variant name).
    pub fn as_str(&self) -> &'static str {
        match self {
            ServerView::Editor => "editor",
            ServerView::Metrics => "metrics",
            ServerView::Slowlog => "slowlog",
            ServerView::MemoryAnalysis => "memoryanalysis",
            ServerView::Clients => "clients",
            ServerView::Monitor => "monitor",
            ServerView::Config => "config",
            ServerView::Acl => "acl",
            ServerView::Search => "search",
            ServerView::Functions => "functions",
            ServerView::LuaScripts => "luascripts",
            ServerView::Persistence => "persistence",
            ServerView::KeyspaceNotifications => "keyspacenotifications",
            ServerView::Pubsub => "pubsub",
            ServerView::Topology => "topology",
            ServerView::Hotkeys => "hotkeys",
            ServerView::ValueSearch => "valuesearch",
            ServerView::TimeSeriesExplorer => "timeseriesexplorer",
        }
    }
    /// The probed commands this panel cannot function without — when one is
    /// missing or denied on the server, the route renders a placeholder
    /// instead of the panel. Panels that still have something to offer
    /// without the server (the memory analyzer's offline RDB mode, the local
    /// Lua library) or that are gated elsewhere (Search by module, Topology
    /// by server type) list nothing here and degrade section by section.
    pub const fn required_commands(self) -> &'static [ServerCommand] {
        match self {
            ServerView::Metrics | ServerView::Persistence => &[ServerCommand::Info],
            ServerView::Slowlog => &[ServerCommand::SlowlogGet],
            ServerView::Hotkeys => &[ServerCommand::HotkeysGet],
            ServerView::Clients => &[ServerCommand::ClientList],
            ServerView::Monitor => &[ServerCommand::Monitor],
            ServerView::Config => &[ServerCommand::ConfigGet],
            ServerView::Acl => &[ServerCommand::AclList],
            ServerView::Functions => &[ServerCommand::FunctionList],
            ServerView::KeyspaceNotifications => &[ServerCommand::Subscribe],
            ServerView::ValueSearch => &[ServerCommand::Scan],
            ServerView::TimeSeriesExplorer => &[ServerCommand::TsMRange],
            ServerView::Editor
            | ServerView::MemoryAnalysis
            | ServerView::Search
            | ServerView::LuaScripts
            | ServerView::Pubsub
            | ServerView::Topology => &[],
        }
    }

    /// Whether the panel is kept when the route leaves it, for as long as
    /// its tab stays on the same `(server, db)`.
    ///
    /// Long-running scans (`MemoryAnalysis`, `ValueSearch`), active
    /// capture/stream buffers (`Pubsub`, `Monitor`, `KeyspaceNotifications` —
    /// live Redis feeds auto-stop when leaving so zero background streaming
    /// runs while hidden), and passive form/draft/query panels (`Search`,
    /// `LuaScripts`, `Functions`, `TimeSeriesExplorer`, `Config`, `Acl`,
    /// `Clients` — zero background polling timers) survive hops to `Keys` so
    /// captured rows, sample summaries, unsaved drafts, and complex queries are
    /// not wiped. Background-polling (`Metrics`, `Slowlog`, `Hotkeys`,
    /// `Topology`, `Persistence`) panels drop on leave so hidden views never
    /// issue background Redis traffic.
    pub const fn survives_navigation(self) -> bool {
        matches!(
            self,
            ServerView::MemoryAnalysis
                | ServerView::ValueSearch
                | ServerView::Monitor
                | ServerView::KeyspaceNotifications
                | ServerView::Pubsub
                | ServerView::Search
                | ServerView::LuaScripts
                | ServerView::Functions
                | ServerView::TimeSeriesExplorer
                | ServerView::Config
                | ServerView::Acl
                | ServerView::Clients
        )
    }

    /// Whether this build has the panel.
    pub const fn in_this_build(self) -> bool {
        true
    }

    /// Parse a connection-scoped view name (expects an already-lowercased str).
    pub fn from_name(s: &str) -> Option<ServerView> {
        Some(match s {
            "editor" => ServerView::Editor,
            "metrics" => ServerView::Metrics,
            "slowlog" => ServerView::Slowlog,
            "memoryanalysis" => ServerView::MemoryAnalysis,
            "clients" => ServerView::Clients,
            "monitor" => ServerView::Monitor,
            "config" => ServerView::Config,
            "acl" => ServerView::Acl,
            "search" => ServerView::Search,
            "functions" => ServerView::Functions,
            "luascripts" => ServerView::LuaScripts,
            "persistence" => ServerView::Persistence,
            "keyspacenotifications" => ServerView::KeyspaceNotifications,
            "pubsub" => ServerView::Pubsub,
            "topology" => ServerView::Topology,
            "hotkeys" => ServerView::Hotkeys,
            "valuesearch" => ServerView::ValueSearch,
            "timeseriesexplorer" => ServerView::TimeSeriesExplorer,
            _ => return None,
        })
    }

    /// Resolve a persisted or deep-link view name, mapping legacy `serverload`
    /// and `serverinfo` routes to [`ServerView::Metrics`] with the matching tab.
    pub fn from_name_with_metrics_tab(s: &str) -> Option<(ServerView, Option<MetricsTab>)> {
        let normalized = s.trim().to_ascii_lowercase();
        match normalized.as_str() {
            "serverload" => Some((ServerView::Metrics, Some(MetricsTab::CommandStats))),
            "serverinfo" => Some((ServerView::Metrics, Some(MetricsTab::RawInfo))),
            other => Self::from_name(other).map(|view| (view, None)),
        }
    }
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use super::*;

    /// `in_this_build` is about what the browser lacks: the desktop has
    /// every panel, and a name written in a saved route still means it.
    #[test]
    fn the_desktop_has_every_panel() {
        for name in [
            "editor",
            "metrics",
            "slowlog",
            "memoryanalysis",
            "clients",
            "monitor",
            "config",
            "acl",
            "search",
            "functions",
            "luascripts",
            "persistence",
            "keyspacenotifications",
            "pubsub",
            "topology",
            "hotkeys",
            "valuesearch",
            "timeseriesexplorer",
        ] {
            let view = ServerView::from_name(name).expect(name);
            assert_eq!(view.as_str(), name);
            assert!(view.in_this_build(), "{name}");
            // Scan results, captured streams (Monitor/KSN/Pub/Sub), and passive
            // draft/query panels survive navigation; background-polling panels are rebuilt.
            let kept_across_hops = matches!(
                name,
                "memoryanalysis"
                    | "valuesearch"
                    | "monitor"
                    | "keyspacenotifications"
                    | "pubsub"
                    | "search"
                    | "luascripts"
                    | "functions"
                    | "timeseriesexplorer"
                    | "config"
                    | "acl"
                    | "clients"
            );
            assert_eq!(view.survives_navigation(), kept_across_hops, "{name}");
        }
        assert_eq!(
            ServerView::from_name_with_metrics_tab("serverload"),
            Some((ServerView::Metrics, Some(MetricsTab::CommandStats)))
        );
        assert_eq!(
            ServerView::from_name_with_metrics_tab("serverinfo"),
            Some((ServerView::Metrics, Some(MetricsTab::RawInfo)))
        );
        assert_eq!(ServerView::from_name_with_metrics_tab("workbench"), None);
        assert_eq!(ServerView::from_name_with_metrics_tab("benchmark"), None);
    }
}
