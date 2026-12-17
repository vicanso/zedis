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

use crate::views::config_doc::ConfigDocMap;
use crate::views::unavailable_chip;

mod render;
use crate::{
    connection::{
        Capability, DangerKind, ServerCommand, ServerDb, config_get_all, config_load, config_rewrite, config_set,
        floors, get_server, get_servers,
    },
    error::Error,
    helpers::{ConfigEditAction, card_background, get_mono_font_family, humanize_keystroke},
    states::{
        ServerEvent, ZedisGlobalStore, ZedisServerState, dialog_button_props, escalate_dangerous_body, i18n_common,
        i18n_config_editor,
    },
    views::{CopyDialogPurpose, ZedisCopyKeyDialog, config_doc::load_config_docs, confirm_dangerous_command},
};
use gpui::{App, Entity, FocusHandle, Hsla, SharedString, Subscription, Task, Window, div, prelude::*, px, rems};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Icon, Sizable, StyledExt, WindowExt,
    button::{Button, ButtonVariants},
    checkbox::Checkbox,
    diff::{Diff, DiffFile, DiffHunkSeparator, DiffInlineUnit, DiffMode, DiffState},
    empty::{Empty, EmptyHeader, EmptyMedia, EmptyTitle},
    h_flex,
    input::{Input, InputEvent, InputState},
    label::Label,
    notification::Notification,
    separator::Separator,
    spinner::Spinner,
    tag::Tag,
    tooltip::Tooltip,
    v_flex,
};
use rust_i18n::t;
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;
use tracing::error;
use zedis_ui::{ZedisDialog, ZedisSelect, ZedisSelectEvent, help_popover, panel_header};

type Result<T, E = Error> = std::result::Result<T, E>;

/// A computed `CONFIG GET *` diff between the active server and another:
/// only the parameters whose values differ, plus the two column labels and
/// virtualized split diff state.
struct ConfigDiff {
    local_label: SharedString,
    other_label: SharedString,
    /// `(parameter, local value, other value)`; a value absent on one side is
    /// an empty string.
    rows: Vec<(SharedString, SharedString, SharedString)>,
    state: Entity<DiffState>,
}

fn build_config_diff_files(rows: &[(SharedString, SharedString, SharedString)], filter: &str) -> Vec<DiffFile> {
    let filter_lower = filter.to_lowercase();
    let filtered: Vec<&(SharedString, SharedString, SharedString)> = rows
        .iter()
        .filter(|(k, _, _)| filter_lower.is_empty() || k.to_lowercase().contains(&filter_lower))
        .collect();
    if filtered.is_empty() {
        return Vec::new();
    }
    let clean = |s: &str| s.replace(['\r', '\n'], " ");
    let n = filtered.len();
    let mut patch = format!("--- a/config\n+++ b/config\n@@ -1,{n} +1,{n} @@\n");
    for (k, lv, _) in &filtered {
        patch.push('-');
        patch.push_str(k.as_ref());
        patch.push_str(" = ");
        patch.push_str(&clean(lv.as_ref()));
        patch.push('\n');
    }
    for (k, _, ov) in &filtered {
        patch.push('+');
        patch.push_str(k.as_ref());
        patch.push_str(" = ");
        patch.push_str(&clean(ov.as_ref()));
        patch.push('\n');
    }
    DiffFile::parse(&patch).unwrap_or_default()
}

/// Editing control inferred for a config value. A curated catalog of known
/// enum parameters (by name) is consulted first; otherwise the type is guessed
/// from the current value: `yes`/`no` → checkbox, a parseable number → numeric
/// input, anything else → plain text.
#[derive(Clone, Copy, PartialEq)]
enum ConfigKind {
    /// Known enum parameter — pick from a fixed candidate list (a dropdown).
    Enum(&'static [&'static str]),
    Bool,
    Number,
    Text,
}

/// Every `maxmemory-policy` value, the stable eight first so they form a
/// prefix; the two Redis 8.6 least-recently-*modified* policies sit last and
/// are offered only behind `floors::MAXMEMORY_LRM`.
const MAXMEMORY_POLICIES: &[&str] = &[
    "noeviction",
    "allkeys-lru",
    "allkeys-lfu",
    "allkeys-random",
    "volatile-lru",
    "volatile-lfu",
    "volatile-random",
    "volatile-ttl",
    "allkeys-lrm",
    "volatile-lrm",
];
/// How many of `MAXMEMORY_POLICIES` every supported server understands.
const STABLE_MAXMEMORY_POLICIES: usize = 8;

/// Candidate values for well-known enum config parameters. Curated and kept
/// version-independent (only options stable across Redis versions) — with one
/// gated exception: `lrm` adds Redis 8.6's least-recently-modified eviction
/// policies, and the caller sets it from `floors::MAXMEMORY_LRM` (Valkey never
/// has them). The editor always also offers the server's current value, so an
/// option added in a newer Redis is never lost. Parameters not listed fall
/// back to value inference.
fn config_enum_options(key: &str, lrm: bool) -> Option<&'static [&'static str]> {
    let opts: &[&str] = match key {
        "maxmemory-policy" if lrm => MAXMEMORY_POLICIES,
        "maxmemory-policy" => &MAXMEMORY_POLICIES[..STABLE_MAXMEMORY_POLICIES],
        "appendfsync" => &["everysec", "always", "no"],
        "loglevel" => &["debug", "verbose", "notice", "warning", "nothing"],
        "tls-auth-clients" => &["no", "yes", "optional"],
        "repl-diskless-load" => &["disabled", "on-empty-db", "swapdb"],
        "sanitize-dump-payload" => &["no", "yes", "clients"],
        "propagation-error-behavior" => &["ignore", "panic", "panic-on-replicas"],
        "cluster-preferred-endpoint-type" => &["ip", "hostname", "unknown-endpoint"],
        "supervised" => &["no", "upstart", "systemd", "auto"],
        "oom-score-adj" => &["no", "yes", "relative", "absolute"],
        "acl-pubsub-default" => &["resetchannels", "allchannels"],
        "syslog-facility" => &[
            "user", "local0", "local1", "local2", "local3", "local4", "local5", "local6", "local7",
        ],
        // yes/no/local tri-state guards — not plain booleans.
        "enable-protected-configs" | "enable-debug-command" | "enable-module-command" => &["no", "yes", "local"],
        _ => return None,
    };
    Some(opts)
}

fn config_kind(key: &str, value: &str, lrm: bool) -> ConfigKind {
    if let Some(opts) = config_enum_options(key, lrm) {
        return ConfigKind::Enum(opts);
    }
    match value {
        "yes" | "no" => ConfigKind::Bool,
        _ if !value.is_empty() && value.parse::<f64>().is_ok() => ConfigKind::Number,
        _ => ConfigKind::Text,
    }
}

/// A section the config parameters are grouped into. `label` is a fixed
/// technical string (a prefix pattern, shown mono); `desc_key` is an i18n key
/// (under `config_editor`) for the human description. A parameter joins the
/// first group any of its `prefixes` matches (`starts_with`); anything left
/// over falls into a synthetic "others" section.
struct ConfigGroup {
    label: &'static str,
    desc_key: &'static str,
    prefixes: &'static [&'static str],
}

/// Groups in display order. Prefixes are chosen specific enough to avoid
/// cross-group collisions (e.g. `set-max` not `set-`, so `set-proc-title`
/// doesn't land in data types).
/// Order: the parameters people most often view/tune first (memory,
/// persistence, network, security, replication, logging, latency), then the
/// situational/advanced groups (cluster, TLS, active defrag, data-type
/// tuning, scripting). The "others" bucket always renders after all of these.
const CONFIG_GROUPS: &[ConfigGroup] = &[
    ConfigGroup {
        label: "maxmemory-*",
        desc_key: "group_memory",
        prefixes: &["maxmemory"],
    },
    ConfigGroup {
        label: "aof-* / appendonly",
        desc_key: "group_aof",
        prefixes: &[
            "appendonly",
            "appendfsync",
            "appendfilename",
            "appenddirname",
            "aof",
            "auto-aof-rewrite",
            "no-appendfsync-on-rewrite",
        ],
    },
    ConfigGroup {
        label: "rdb-* / snapshot",
        desc_key: "group_rdb",
        prefixes: &[
            "save",
            "rdb",
            "dbfilename",
            "dir",
            "stop-writes-on-bgsave-error",
            "sanitize-dump-payload",
        ],
    },
    ConfigGroup {
        label: "client-* / network",
        desc_key: "group_network",
        prefixes: &[
            "maxclients",
            "timeout",
            "tcp",
            "client",
            "bind",
            "port",
            "unixsocket",
            "socket",
            "protected-mode",
        ],
    },
    ConfigGroup {
        label: "acl-* / auth",
        desc_key: "group_security",
        prefixes: &[
            "requirepass",
            "acl",
            "enable-protected",
            "enable-debug",
            "enable-module",
            "rename-command",
        ],
    },
    ConfigGroup {
        label: "repl-* / replica-*",
        desc_key: "group_replication",
        prefixes: &[
            "repl",
            "slave",
            "min-replicas",
            "min-slaves",
            "master",
            "propagation-error",
        ],
    },
    ConfigGroup {
        label: "log-* / syslog",
        desc_key: "group_logging",
        prefixes: &["logfile", "loglevel", "syslog", "crash-"],
    },
    ConfigGroup {
        label: "latency / slowlog / commandlog",
        desc_key: "group_observability",
        prefixes: &["latency", "slowlog", "commandlog"],
    },
    ConfigGroup {
        label: "cluster-*",
        desc_key: "group_cluster",
        prefixes: &["cluster"],
    },
    ConfigGroup {
        label: "tls-*",
        desc_key: "group_tls",
        prefixes: &["tls"],
    },
    ConfigGroup {
        label: "active-defrag-*",
        desc_key: "group_defrag",
        prefixes: &["activedefrag", "active-defrag"],
    },
    ConfigGroup {
        label: "hash / list / set / zset",
        desc_key: "group_datatypes",
        prefixes: &[
            "hash-max",
            "list-max",
            "list-compress",
            "set-max",
            "zset-max",
            "stream-node-max",
            "hll-sparse",
            "activerehashing",
            "proto-max-bulk-len",
        ],
    },
    ConfigGroup {
        label: "lua / functions",
        desc_key: "group_scripting",
        prefixes: &["lua", "functions", "busy-reply-threshold"],
    },
];

/// What a load hands the page: the parameters, their aliases, the config file.
type LoadedConfigs = (
    Vec<(SharedString, SharedString)>,
    HashMap<SharedString, Vec<SharedString>>,
    String,
);

/// The config list as the page draws it: narrowed by the filter box, bucketed
/// into [`CONFIG_GROUPS`] order, the rest in `others`.
struct GroupedConfigs {
    /// What it was built from: the filter text and `configs_version`.
    filter: String,
    version: u64,
    buckets: Vec<Vec<(SharedString, SharedString)>>,
    others: Vec<(SharedString, SharedString)>,
}

impl GroupedConfigs {
    /// A parameter is kept when the filter is in its name or in one of its
    /// aliases: the row lists one name, and the other is just as much its own.
    fn build(
        configs: &[(SharedString, SharedString)],
        aliases: &HashMap<SharedString, Vec<SharedString>>,
        filter: &str,
        version: u64,
    ) -> Self {
        let needle = filter.to_lowercase();
        let named = |name: &SharedString| name.to_lowercase().contains(&needle);
        let mut buckets: Vec<Vec<(SharedString, SharedString)>> = vec![Vec::new(); CONFIG_GROUPS.len()];
        let mut others: Vec<(SharedString, SharedString)> = Vec::new();
        for (k, v) in configs {
            if !needle.is_empty() && !named(k) && !aliases.get(k).is_some_and(|names| names.iter().any(named)) {
                continue;
            }
            // Anything not matching a known group falls into "others".
            match config_group_index(k) {
                Some(i) => buckets[i].push((k.clone(), v.clone())),
                None => others.push((k.clone(), v.clone())),
            }
        }
        Self {
            filter: filter.to_string(),
            version,
            buckets,
            others,
        }
    }
}

/// The group index a config key belongs to, or `None` for the "others" bucket.
fn config_group_index(key: &str) -> Option<usize> {
    CONFIG_GROUPS
        .iter()
        .position(|g| g.prefixes.iter().any(|p| key.starts_with(p)))
}

/// Reference description for a well-known config parameter, shown in the
/// scrollable help popover behind the card's `?`. `(en, cn)` pairs: the
/// English is extracted from the bundled official redis.conf (reflowed to
/// Markdown); the Chinese is a faithful translation of it. Returns Chinese
/// when `zh` is set, English otherwise. Parameters without an entry show
/// no `?`.
pub struct ZedisConfigEditor {
    server_state: Entity<ZedisServerState>,
    /// Tracked on the root so a config edit can grab focus (see the edit
    /// handler), letting the `Esc` capture handler cancel the edit before the
    /// keystroke bubbles up to the global "back" binding.
    focus_handle: FocusHandle,
    configs: Vec<(SharedString, SharedString)>,
    /// The other names a parameter answers to, by the name `configs` lists
    /// it under (`replica-read-only` → `slave-read-only`): the server
    /// answers with both, and they are one row (#202).
    aliases: HashMap<SharedString, Vec<SharedString>>,
    /// Bumped whenever `configs` is replaced — half of the key of `grouped`.
    configs_version: u64,
    /// `configs` filtered and bucketed by section: what `render` draws.
    /// Kept between frames, because a frame is a hover or a scroll and the
    /// list is some 200–400 parameters: filtering it used to allocate a
    /// lowercase copy of every name, clone every pair and re-bucket them,
    /// on every paint of the page.
    grouped: Option<Rc<GroupedConfigs>>,
    filter_state: Entity<InputState>,
    filter: String,
    editing_key: Option<SharedString>,
    edit_state: Entity<InputState>,
    /// Numeric-only input used when editing a value that parses as a number.
    number_state: Entity<InputState>,
    /// Checkbox state used when editing a `yes`/`no` value.
    editing_bool: bool,
    /// Current selection used when editing a known enum value (dropdown).
    editing_enum: SharedString,
    /// Searchable-style dropdown (`ZedisSelect`, matching the settings UI) and
    /// its change subscription for the active enum edit; `None` otherwise. A
    /// stateful view entity, so it's created on entering an enum edit rather
    /// than inline per render.
    enum_select: Option<(Entity<ZedisSelect>, Subscription)>,
    loading: bool,
    /// The `CONFIG GET *` in flight. Replaced — and so cancelled — when the
    /// server changes: a load for the previous server that landed after the
    /// switch showed its parameters as the new one's, and while it ran the
    /// `loading` guard turned the new server's load away, so it never came.
    _load_task: Option<Task<()>>,
    /// True while a cross-server compare fetches the target's `CONFIG GET *`,
    /// so the header shows the same spinner as the initial load (the fetch can
    /// be slow against a remote / cluster target).
    comparing: bool,
    /// Set when the `CONFIG GET *` load fails, so the body shows the error
    /// instead of a misleading empty "no data" panel.
    error: Option<SharedString>,
    /// `config_file` from `INFO server`, read alongside the config load.
    /// Empty when the server was started without one, and then `CONFIG
    /// REWRITE` can only fail — every edit here is runtime-only, which the
    /// header says instead of offering a button that errors. On a cluster
    /// this is the polled node's path; it answers "are config files in use
    /// here", which is what the affordance turns on.
    config_file: SharedString,
    pending_notification: Option<Notification>,
    /// Active cross-server config comparison (`None` = normal editor view).
    diff: Option<ConfigDiff>,
    /// redis.conf help for the current UI language. Loaded once when this
    /// view is created (and reloaded only if the locale flips while open);
    /// not re-fetched on scroll/repaint.
    config_docs: ConfigDocMap,
    /// Locale flag the `config_docs` map was loaded for (`true` = zh).
    config_docs_zh: bool,
    _subscriptions: Vec<Subscription>,
}

impl ZedisConfigEditor {
    /// The grouping `render` draws, rebuilt only when the filter text or the
    /// config list changed since the last frame.
    fn grouped_configs(&mut self) -> Rc<GroupedConfigs> {
        if let Some(grouped) = &self.grouped
            && grouped.version == self.configs_version
            && grouped.filter == self.filter
        {
            return grouped.clone();
        }
        let grouped = Rc::new(GroupedConfigs::build(
            &self.configs,
            &self.aliases,
            &self.filter,
            self.configs_version,
        ));
        self.grouped = Some(grouped.clone());
        grouped
    }

    pub fn new(server_state: Entity<ZedisServerState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter_state =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n_config_editor(cx, "filter_placeholder")));
        let edit_state = cx.new(|cx| InputState::new(window, cx));
        // Shared single-line field for values classified as numeric. Kept as a
        // plain `InputState` (not `NumberInput`) so the edit card can pin a
        // fixed control height — `NumberInput`'s internal `flex_1` ballooned
        // the grid card. Values are still free text so multi-token configs
        // (e.g. `save 3600 1`) remain editable if reclassified later.
        let number_state = cx.new(|cx| InputState::new(window, cx));
        let mut subscriptions = Vec::new();

        subscriptions.push(cx.subscribe(&filter_state, |this, state, event, cx| {
            if matches!(event, InputEvent::Change) {
                this.filter = state.read(cx).value().to_string();
                let filter = this.filter.clone();
                if let Some(diff) = &this.diff {
                    let files = build_config_diff_files(&diff.rows, &filter);
                    diff.state.update(cx, |diff_state, cx| {
                        diff_state.set_files(files, cx);
                    });
                }
                cx.notify();
            }
        }));

        subscriptions.push(cx.subscribe(&server_state, |this, _server_state, event, cx| {
            if matches!(event, ServerEvent::ServerSelected(_)) {
                this.editing_key = None;
                this.enum_select = None;
                // The previous server's parameters go now — the version bump
                // drops the grouping `render` caches, which otherwise kept
                // drawing them, editable, until the new list arrived — and
                // its load in flight is cancelled rather than waited for.
                this.configs.clear();
                this.aliases.clear();
                this.configs_version += 1;
                this.config_file = SharedString::default();
                this.diff = None;
                this._load_task = None;
                this.loading = false;
                this.load_configs(cx);
            }
        }));

        let config_docs_zh = cx.global::<ZedisGlobalStore>().read(cx).locale().starts_with("zh");
        let mut this = Self {
            server_state,
            focus_handle: cx.focus_handle(),
            configs: Vec::new(),
            aliases: HashMap::new(),
            configs_version: 0,
            grouped: None,
            filter_state,
            filter: String::new(),
            editing_key: None,
            edit_state,
            number_state,
            editing_bool: false,
            editing_enum: SharedString::default(),
            enum_select: None,
            loading: false,
            _load_task: None,
            comparing: false,
            error: None,
            config_file: SharedString::default(),
            pending_notification: None,
            diff: None,
            config_docs: load_config_docs(config_docs_zh),
            config_docs_zh,
            _subscriptions: subscriptions,
        };
        this.load_configs(cx);
        this.ensure_config_docs(cx);
        this
    }

    /// Reload help JSON only when the UI language no longer matches the map.
    fn refresh_docs_if_locale_changed(&mut self, cx: &mut Context<Self>) {
        let zh = cx.global::<ZedisGlobalStore>().read(cx).locale().starts_with("zh");
        if zh != self.config_docs_zh {
            self.config_docs = load_config_docs(zh);
            self.config_docs_zh = zh;
            self.ensure_config_docs(cx);
        }
    }

    /// [`load_config_docs`] already filled the map from rust-embed.
    #[cfg(not(target_family = "wasm"))]
    fn ensure_config_docs(&mut self, cx: &mut Context<Self>) {
        let _ = (self, cx);
    }

    /// The file is not in the wasm: GET it, and notify when it lands.
    #[cfg(target_family = "wasm")]
    fn ensure_config_docs(&mut self, cx: &mut Context<Self>) {
        if !self.config_docs.is_empty() {
            return;
        }
        let zh = self.config_docs_zh;
        let path = if zh {
            "assets/config_docs/zh.json"
        } else {
            "assets/config_docs/en.json"
        };
        let entity = cx.entity().downgrade();
        crate::web_fetch::get_bytes(cx, path, move |cx, bytes| {
            let Some(this) = entity.upgrade() else {
                return;
            };
            this.update(cx, |this, cx| {
                if this.config_docs_zh != zh {
                    return;
                }
                if let Some(bytes) = bytes {
                    this.config_docs = super::config_doc::parse_config_docs(path, &bytes);
                }
                cx.notify();
            });
        });
    }

    fn load_configs(&mut self, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        let server_state = self.server_state.read(cx);
        let server_id = server_state.server_id().to_string();
        let db = server_state.db();
        // No active connection yet — e.g. a restored `config` route recreated
        // this view before `ServerSelected` wired up the server. Querying with
        // an empty id would hit `get_server("")` → "Redis config not found".
        // The ServerSelected subscription reloads once the connection is ready.
        if server_id.is_empty() {
            return;
        }
        self.loading = true;
        self._load_task = Some(cx.spawn(async move |handle, cx| {
            let task = cx.background_spawn(async move {
                // `config_file` says whether the edits below can be made to
                // survive a restart.
                let loaded = config_load(&ServerDb::new(server_id, db)).await?;
                let configs: Vec<(SharedString, SharedString)> =
                    loaded.params.into_iter().map(|(k, v)| (k.into(), v.into())).collect();
                let aliases: HashMap<SharedString, Vec<SharedString>> = loaded
                    .aliases
                    .into_iter()
                    .map(|(name, aliases)| (name.into(), aliases.into_iter().map(Into::into).collect()))
                    .collect();
                Ok((configs, aliases, loaded.config_file))
            });
            let result: Result<LoadedConfigs> = task.await;
            let _ = handle.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok((configs, aliases, config_file)) => {
                        this.configs = configs;
                        this.aliases = aliases;
                        this.configs_version += 1;
                        this.config_file = config_file.into();
                        this.error = None;
                    }
                    Err(e) => {
                        error!(error = %e, "load configs failed");
                        this.error = Some(e.to_string().into());
                    }
                }
                cx.notify();
            });
        }));
    }

    /// `CONFIG REWRITE` on every master — it is not gossiped, and on a
    /// cluster each node keeps its own file.
    fn rewrite_config(&mut self, cx: &mut Context<Self>) {
        if !self.server_state.read(cx).can(Capability::ConfigWrite) {
            return;
        }
        let server_state = self.server_state.read(cx);
        let server_id = server_state.server_id().to_string();
        let db = server_state.db();
        if server_id.is_empty() {
            return;
        }
        cx.spawn(async move |handle, cx| {
            let task = cx.background_spawn(async move {
                config_rewrite(&ServerDb::new(server_id, db)).await?;
                Ok(())
            });
            let result: Result<()> = task.await;
            let _ = handle.update(cx, |this, cx| {
                match result {
                    Ok(()) => {
                        this.pending_notification = Some(Notification::success(i18n_config_editor(cx, "rewrite_done")));
                    }
                    Err(e) => {
                        let explained = this
                            .server_state
                            .update(cx, |state, cx| state.note_command_error(&e, cx));
                        if !explained {
                            let msg: SharedString =
                                format!("{}: {}", i18n_config_editor(cx, "rewrite_failed"), e).into();
                            this.pending_notification = Some(Notification::error(msg));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The confirm for `CONFIG REWRITE`: it rewrites a file on the server,
    /// and with the *whole* running configuration, not only what was
    /// changed here.
    fn open_rewrite_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
        let body = t!(
            "config_editor.rewrite_confirm_body",
            path = self.config_file.as_ref(),
            locale = &locale
        )
        .to_string();
        let server_id = self.server_state.read(cx).server_id().to_string();
        let entity = cx.entity().downgrade();
        ZedisDialog::new_alert(
            i18n_config_editor(cx, "rewrite_confirm_title"),
            escalate_dangerous_body(cx, &server_id, body),
        )
        .danger()
        .ok_text(i18n_config_editor(cx, "rewrite"))
        .cancel_text(i18n_common(cx, "cancel"))
        .ok_shortcut(humanize_keystroke("secondary-enter"))
        .on_ok(move |_, window, cx| {
            if let Some(this) = entity.upgrade() {
                this.update(cx, |this, cx| this.rewrite_config(cx));
            }
            window.close_dialog(cx);
            true
        })
        .open(window, cx);
    }

    fn save_config(&mut self, key: SharedString, value: SharedString, cx: &mut Context<Self>) {
        // Defense in depth — the pencil is hidden without ConfigWrite.
        if !self.server_state.read(cx).can(Capability::ConfigWrite) {
            return;
        }
        let server_state = self.server_state.read(cx);
        let server_id = server_state.server_id().to_string();
        let db = server_state.db();
        cx.spawn(async move |handle, cx| {
            let key_clone = key.clone();
            let value_clone = value.clone();
            // Behind the CONFIG SET dialog, so the bridge hears the answer.
            let confirmed = get_server(&server_id).map(|s| s.name).unwrap_or_default();
            let task = cx.background_spawn(async move {
                config_set(
                    &ServerDb::new(server_id, db).confirmed(confirmed),
                    key.as_str(),
                    value.as_str(),
                )
                .await?;
                Ok(())
            });
            let result: Result<()> = task.await;
            let _ = handle.update(cx, |this, cx| {
                this.editing_key = None;
                this.enum_select = None;
                match result {
                    Ok(()) => {
                        if let Some(entry) = this.configs.iter_mut().find(|(k, _)| k == &key_clone) {
                            entry.1 = value_clone;
                            // The card draws the cached grouping; without a
                            // new version it kept showing the old value.
                            this.configs_version += 1;
                        }
                        this.pending_notification = Some(Notification::success(i18n_config_editor(cx, "save_success")));
                    }
                    Err(e) => {
                        let msg: SharedString = format!("{}: {}", i18n_config_editor(cx, "save_failed"), e).into();
                        this.pending_notification = Some(Notification::error(msg));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Open the server picker (copy dialog reused as a server / db picker) and,
    /// on OK, compare this server's `CONFIG GET *` against the chosen one.
    fn open_compare_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let server_state = self.server_state.read(cx);
        let source_id = server_state.server_id().to_string();
        let source_db = server_state.db();
        if get_servers().map(|s| s.is_empty()).unwrap_or(true) {
            return;
        }
        let view = cx
            .new(|cx| ZedisCopyKeyDialog::new(source_id.into(), source_db, CopyDialogPurpose::PickServer, window, cx));
        let view_child = view.clone();
        let view_ok = view.clone();
        let editor = cx.entity().downgrade();
        ZedisDialog::new(i18n_config_editor(cx, "compare_title"))
            .w(px(460.))
            .ok_text(i18n_config_editor(cx, "compare_title"))
            .cancel_text(i18n_common(cx, "cancel"))
            .button_props(
                dialog_button_props(cx)
                    .ok_text(i18n_config_editor(cx, "compare_title"))
                    .cancel_text(i18n_common(cx, "cancel")),
            )
            .child(move || view_child.clone())
            .on_ok(move |_, _window, cx| {
                let Some(target_id) = view_ok.read(cx).target_server_id() else {
                    return false;
                };
                let target_db = view_ok.read(cx).target_db(cx);
                if let Some(editor) = editor.upgrade() {
                    editor.update(cx, |this, cx| this.run_compare(target_id, target_db, cx));
                }
                true
            })
            .open(window, cx);
    }

    /// Fetch `CONFIG GET *` from the target and store the differing parameters.
    fn run_compare(&mut self, target_id: SharedString, target_db: usize, cx: &mut Context<Self>) {
        // Show the header spinner immediately; the target fetch below is async.
        self.comparing = true;
        cx.notify();
        let local = self.configs.clone();
        let local_id = self.server_state.read(cx).server_id().to_string();
        let local_label: SharedString = get_server(&local_id)
            .map(|s| s.name.into())
            .unwrap_or_else(|_| local_id.clone().into());
        let other_label: SharedString = get_server(&target_id)
            .map(|s| s.name.into())
            .unwrap_or_else(|_| target_id.clone());
        cx.spawn(async move |handle, cx| {
            let task = cx.background_spawn(async move {
                let map = config_get_all(&ServerDb::new(target_id.to_string(), target_db)).await?;
                Ok::<HashMap<String, String>, Error>(map)
            });
            let result = task.await;
            let _ = handle.update(cx, |this, cx| {
                this.comparing = false;
                match result {
                    Ok(other_map) => {
                        let mut local_map: HashMap<String, String> =
                            local.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
                        let mut keys: BTreeSet<String> = local_map.keys().cloned().collect();
                        keys.extend(other_map.keys().cloned());
                        let mut rows: Vec<(SharedString, SharedString, SharedString)> = Vec::new();
                        for key in keys {
                            let lv = local_map.remove(&key).unwrap_or_default();
                            let ov = other_map.get(&key).cloned().unwrap_or_default();
                            if lv != ov {
                                rows.push((key.into(), lv.into(), ov.into()));
                            }
                        }
                        let files = build_config_diff_files(&rows, &this.filter);
                        let state = cx.new(|cx| {
                            DiffState::new(files, cx)
                                .with_mode(DiffMode::Split)
                                .with_context_lines(None)
                                .with_inline_unit(Some(DiffInlineUnit::Word))
                        });
                        this.diff = Some(ConfigDiff {
                            local_label,
                            other_label,
                            rows,
                            state,
                        });
                        cx.notify();
                    }
                    Err(e) => {
                        let msg: SharedString = format!("{}: {e}", i18n_config_editor(cx, "compare_failed")).into();
                        this.pending_notification = Some(Notification::error(msg));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn close_diff(&mut self, cx: &mut Context<Self>) {
        self.diff = None;
        cx.notify();
    }

    /// Build the enum-edit dropdown (`ZedisSelect`, matching the settings UI)
    /// for `value` among `options`. The server's current value is always
    /// included so an option from a newer Redis isn't lost. The subscription
    /// mirrors the selection into `editing_enum` for the eventual save.
    fn build_enum_select(
        &mut self,
        options: &[&str],
        value: &SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut opts: Vec<SharedString> = options.iter().map(|s| SharedString::from(*s)).collect();
        if !opts.iter().any(|o| o.as_ref() == value.as_ref()) {
            opts.insert(0, value.clone());
        }
        let selected = opts.iter().position(|o| o.as_ref() == value.as_ref());
        let items: Vec<String> = opts.iter().map(|o| o.to_string()).collect();
        self.editing_enum = value.clone();
        let select = cx.new(|cx| ZedisSelect::new(items, selected, window, cx));
        let opts_for_sub = opts;
        let subscription = cx.subscribe(&select, move |this, _sel, event: &ZedisSelectEvent, cx| {
            let ZedisSelectEvent::Change(index) = event;
            if let Some(v) = opts_for_sub.get(*index) {
                this.editing_enum = v.clone();
                cx.notify();
            }
        });
        self.enum_select = Some((select, subscription));
    }

    /// One config parameter as a card: key + edit pencil + value in display
    /// mode; a highlighted card with the editor control + Save/Cancel while
    /// editing. Theme colors are copied to `Copy` locals before any
    /// `cx.listener` closure (borrowing `cx` inside one won't compile).
    fn render_card(
        &self,
        key: SharedString,
        value: SharedString,
        font_family: &SharedString,
        docs: &ConfigDocMap,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let muted = cx.theme().muted_foreground;
        let fg = cx.theme().foreground;
        let primary = cx.theme().primary;
        // Shared card surface, matching the server cards (Home).
        let card_bg = card_background(cx);
        let hover_bg = cx.theme().table_hover;
        let radius = cx.theme().radius;
        let lrm = self.server_state.read(cx).supports(floors::MAXMEMORY_LRM);
        let kind = config_kind(&key, &value, lrm);
        // CONFIG SET is a server write — hide the pencil without
        // Capability::ConfigWrite (read-only keeps values + help visible).
        let can_write = self.server_state.read(cx).can(Capability::ConfigWrite);

        if self.editing_key.as_ref() == Some(&key) {
            let save_key = key.clone();
            // Fixed control-row height. `Input` paints with `.size_full()` and
            // `InputState` with `.flex_1()` / `.flex_grow_1()`; inside a CSS
            // grid card those percentages can resolve against the scroll
            // viewport (or the stretched grid track) instead of the control's
            // natural line height — the card then balloons into a tall empty
            // primary outline with the steppers at the bottom. Settings avoids
            // this by parking `NumberInput` in a fixed-width box; we pin both
            // width and height explicitly. 32px matches `Size::Medium` (`h_8`).
            // Fixed line height for text fields only (`Size::Medium` → `h_8`).
            // Bool / enum keep natural height so the checkbox and dropdown
            // aren't clipped by `overflow_hidden`.
            const EDIT_CONTROL_H: f32 = 32.;
            let pin_control_h = matches!(kind, ConfigKind::Number | ConfigKind::Text);
            let editor = match kind {
                ConfigKind::Enum(_) => self
                    .enum_select
                    .as_ref()
                    .map(|(s, _)| s.clone().into_any_element())
                    .unwrap_or_else(|| div().into_any_element()),
                ConfigKind::Bool => Checkbox::new("config-bool-edit")
                    .checked(self.editing_bool)
                    .label(if self.editing_bool { "yes" } else { "no" })
                    .on_click(cx.listener(|this, checked: &bool, _w, cx| {
                        this.editing_bool = *checked;
                        cx.notify();
                    }))
                    .into_any_element(),
                // Prefer a plain `Input` over `NumberInput` here: NumberInput's
                // root is itself an `h_flex().flex_1()`, which re-introduces the
                // grow bug even when the outer wrapper is height-pinned. The
                // steppers are nice-to-have; a single-line field is reliable.
                // (Settings uses NumberInput only inside a fixed-width column
                // of a horizontal row, not a vertical grid card.)
                ConfigKind::Number => Input::new(&self.number_state)
                    .w_full()
                    .h(px(EDIT_CONTROL_H))
                    .font_family(font_family.clone())
                    .appearance(true)
                    .into_any_element(),
                ConfigKind::Text => Input::new(&self.edit_state)
                    .w_full()
                    .h(px(EDIT_CONTROL_H))
                    .font_family(font_family.clone())
                    .appearance(true)
                    .into_any_element(),
            };
            // Same outer shape as the display card (`div`, not growing
            // `v_flex().flex_1()`): content-sized, shared surface, primary
            // border while editing.
            div()
                .id(SharedString::from(format!("config-card-edit-{key}")))
                .w_full()
                .min_w_0()
                .p_3()
                .border_1()
                .border_color(primary)
                .rounded(radius)
                .bg(card_bg)
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div().min_w_0().overflow_hidden().child(
                                Label::new(key.clone())
                                    .text_sm()
                                    .text_color(muted)
                                    .font_family(font_family.clone()),
                            ),
                        )
                        .child(
                            Label::new(i18n_config_editor(cx, "editing"))
                                .text_xs()
                                .text_color(primary),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .mt_2()
                        .when(pin_control_h, |this| this.h(px(EDIT_CONTROL_H)).overflow_hidden())
                        .child(editor),
                )
                .child(
                    h_flex()
                        .w_full()
                        .mt_2()
                        .gap_2()
                        .child(
                            Button::new("config-save")
                                .small()
                                .primary()
                                .flex_1()
                                .label(i18n_common(cx, "save"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    let v: SharedString = match kind {
                                        ConfigKind::Enum(_) => this.editing_enum.clone(),
                                        ConfigKind::Bool => if this.editing_bool { "yes" } else { "no" }.into(),
                                        ConfigKind::Number => this.number_state.read(cx).value(),
                                        ConfigKind::Text => this.edit_state.read(cx).value(),
                                    };
                                    let key = save_key.clone();
                                    let server_id = this.server_state.read(cx).server_id().to_string();
                                    let line = format!("CONFIG SET {} {}", key, v);
                                    let entity = cx.entity().downgrade();
                                    let value_for_run = v.clone();
                                    let key_for_run = key.clone();
                                    let run = move |_: &mut Window, cx: &mut App| {
                                        let Some(this) = entity.upgrade() else { return };
                                        let key = key_for_run.clone();
                                        let value = value_for_run.clone();
                                        this.update(cx, |this, cx| this.save_config(key, value, cx));
                                    };
                                    if let Ok(server) = get_server(&server_id) {
                                        confirm_dangerous_command(
                                            &server,
                                            this.server_state.read(cx).db(),
                                            &DangerKind::ConfigSet,
                                            Some(&line),
                                            window,
                                            cx,
                                            run,
                                        );
                                    } else {
                                        this.save_config(key, v, cx);
                                    }
                                })),
                        )
                        .child(
                            Button::new("config-cancel")
                                .small()
                                .ghost()
                                .flex_1()
                                .label(i18n_common(cx, "cancel"))
                                // Esc cancels too (`ConfigEditAction` in the
                                // ConfigEdit key context).
                                .tooltip(humanize_keystroke("escape"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.editing_key = None;
                                    this.enum_select = None;
                                    cx.notify();
                                })),
                        ),
                )
                .into_any_element()
        } else {
            let edit_key = key.clone();
            let edit_value = value.clone();
            // Official redis.conf description for the `?` help popover;
            // `None` → no `?` shown. Map is loaded once per paint by the caller.
            // Under an alias when the docs know the parameter by its other
            // name (Valkey's `primaryauth` is Redis' `masterauth`).
            let aliases = self.aliases.get(&key);
            let doc = docs.get(key.as_ref()).cloned().or_else(|| {
                aliases
                    .into_iter()
                    .flatten()
                    .find_map(|alias| docs.get(alias.as_ref()).cloned())
            });
            let alias_tooltip: Option<SharedString> = aliases.map(|names| {
                let names = names.iter().map(|name| name.as_ref()).collect::<Vec<_>>().join(", ");
                let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
                t!("config_editor.alias_tooltip", names = names, locale = locale)
                    .to_string()
                    .into()
            });
            let mut raw_tooltip: Option<SharedString> = None;
            let value_el = if matches!(kind, ConfigKind::Bool) {
                let on = value.as_ref() == "yes";
                let indicator = if on {
                    div().size_1p5().rounded_full().bg(fg.opacity(0.65))
                } else {
                    div()
                        .size_1p5()
                        .rounded_full()
                        .border_1()
                        .border_color(muted.opacity(0.55))
                };
                h_flex()
                    .items_center()
                    .gap_1p5()
                    .child(indicator)
                    .child(
                        Label::new(value.clone())
                            .text_sm()
                            .text_color(fg)
                            .font_family(font_family.clone()),
                    )
                    .into_any_element()
            } else {
                let unlimited_label = i18n_config_editor(cx, "unlimited");
                let shown: SharedString =
                    if let Some(formatted) = format_config_display_value(&key, &value, &unlimited_label) {
                        raw_tooltip = Some(value.clone());
                        formatted.into()
                    } else {
                        value.clone()
                    };
                Label::new(shown)
                    .text_sm()
                    .text_ellipsis()
                    .text_color(fg)
                    .font_family(font_family.clone())
                    .into_any_element()
            };
            let row_group = SharedString::from(format!("config-row-grp-{key}"));
            // One row per parameter: its name, its value, and the help and
            // edit buttons at the end. As a card it was 64px tall, and a
            // screen held some twenty of the few hundred there are.
            h_flex()
                .id(SharedString::from(format!("config-row-{key}")))
                .group(row_group.clone())
                .w_full()
                .min_w_0()
                .h(px(CONFIG_ROW_HEIGHT))
                .px_2()
                .gap_3()
                .items_center()
                .rounded(radius)
                .hover(|this| this.bg(hover_bg))
                .child(
                    div()
                        .id(SharedString::from(format!("config-name-{key}")))
                        .flex_none()
                        .w(px(CONFIG_NAME_WIDTH))
                        .overflow_hidden()
                        // The other names this parameter answers to — it is
                        // listed once, under the newest spelling.
                        .when_some(alias_tooltip, |this, text| {
                            this.tooltip(move |window, cx| Tooltip::new(text.clone()).build(window, cx))
                        })
                        .child(
                            Label::new(key.clone())
                                .text_sm()
                                .text_ellipsis()
                                .text_color(muted)
                                .font_family(font_family.clone()),
                        ),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("config-val-{key}")))
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .when_some(raw_tooltip, |this, raw| {
                            this.tooltip(move |window, cx| Tooltip::new(raw.clone()).build(window, cx))
                        })
                        .child(value_el),
                )
                .child(
                    h_flex()
                        .flex_none()
                        .items_center()
                        .gap_1()
                        // Per-parameter help: a `?` revealed on row hover that
                        // opens a scrollable popover with the official
                        // redis.conf description; shown only when docs exist.
                        .when_some(doc, |this, doc| {
                            this.child(div().opacity(0.0).group_hover(row_group, |s| s.opacity(1.0)).child(
                                help_popover(
                                    SharedString::from(format!("config-help-{key}")),
                                    i18n_common(cx, "help_tooltip"),
                                    doc,
                                ),
                            ))
                        })
                        .when(can_write, |this| {
                            this.child(
                                Button::new(SharedString::from(format!("config-edit-{key}")))
                                    .xsmall()
                                    .ghost()
                                    .icon(Icon::new(IconName::FilePenLine))
                                    .tooltip(i18n_config_editor(cx, "edit_tooltip"))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.editing_key = Some(edit_key.clone());
                                        let kind = config_kind(&edit_key, &edit_value, lrm);
                                        match kind {
                                            ConfigKind::Enum(options) => {
                                                this.build_enum_select(options, &edit_value, window, cx)
                                            }
                                            ConfigKind::Bool => this.editing_bool = edit_value.as_ref() == "yes",
                                            // Focus the input so the user can type at once — and so the
                                            // Esc-to-cancel capture handler is on the focus path.
                                            ConfigKind::Number => this.number_state.update(cx, |state, cx| {
                                                state.set_value(edit_value.clone(), window, cx);
                                                state.focus(window, cx);
                                            }),
                                            ConfigKind::Text => this.edit_state.update(cx, |state, cx| {
                                                state.set_value(edit_value.clone(), window, cx);
                                                state.focus(window, cx);
                                            }),
                                        }
                                        // Bool / enum have no text input to focus; focus the editor root
                                        // so Esc still reaches the capture handler above.
                                        if matches!(kind, ConfigKind::Bool | ConfigKind::Enum(_)) {
                                            this.focus_handle.focus(window, cx);
                                        }
                                        cx.notify();
                                    })),
                            )
                        }),
                )
                .into_any_element()
        }
    }
}

/// Byte-valued configuration keys whose numeric strings are formatted with
/// binary IEC/JEDEC units (KB, MB, GB, TB) when rendered read-only.
const BYTE_SIZE_CONFIG_KEYS: &[&str] = &[
    "maxmemory",
    "auto-aof-rewrite-min-size",
    "client-query-buffer-limit",
    "proto-max-bulk-len",
    "repl-backlog-size",
    "hll-sparse-max-bytes",
];

/// Formats raw Redis config values (`0` limits, byte sizes, `save` RDB schedules)
/// into human-readable display strings while preserving the raw string for
/// tooltips and editing.
fn format_config_display_value(key: &str, raw: &str, unlimited_label: &str) -> Option<String> {
    if matches!(key, "maxmemory" | "maxmemory-clients") && raw == "0" {
        return Some(format!("0 ({unlimited_label})"));
    }
    if BYTE_SIZE_CONFIG_KEYS.contains(&key)
        && let Ok(bytes) = raw.parse::<u64>()
        && bytes >= 1024
    {
        for (unit, scale) in [
            ("TB", 1024_u64.pow(4)),
            ("GB", 1024_u64.pow(3)),
            ("MB", 1024_u64.pow(2)),
            ("KB", 1024_u64),
        ] {
            if bytes >= scale {
                return Some(if bytes.is_multiple_of(scale) {
                    format!("{} {unit}", bytes / scale)
                } else {
                    format!("{:.1} {unit}", bytes as f64 / scale as f64)
                });
            }
        }
    }
    if key == "save" {
        let parts: Vec<&str> = raw.split_whitespace().collect();
        if !parts.is_empty() && parts.len().is_multiple_of(2) {
            let mut rules = Vec::with_capacity(parts.len() / 2);
            for &[secs_str, changes_str] in parts.as_chunks::<2>().0 {
                let secs: u64 = secs_str.parse().ok()?;
                let changes: u64 = changes_str.parse().ok()?;
                let dur = if secs >= 3600 && secs.is_multiple_of(3600) {
                    format!("{}h", secs / 3600)
                } else if secs >= 60 && secs.is_multiple_of(60) {
                    format!("{}m", secs / 60)
                } else {
                    format!("{secs}s")
                };
                rules.push(format!("{dur}/{changes}"));
            }
            return Some(rules.join(", "));
        }
    }
    None
}

/// Height of one parameter's row, and the width its name is given — the
/// longest names ("client-output-buffer-limit") fit, and the values of a
/// column line up.
const CONFIG_ROW_HEIGHT: f32 = 28.;
const CONFIG_NAME_WIDTH: f32 = 230.;

#[cfg(test)]
mod tests {
    use super::{
        ConfigKind, GroupedConfigs, build_config_diff_files, config_enum_options, config_group_index, config_kind,
        format_config_display_value,
    };
    use gpui::SharedString;
    use std::collections::HashMap;

    #[test]
    fn the_grouping_narrows_by_name_ignoring_case_and_keeps_every_pair() {
        let pair = |k: &str, v: &str| (SharedString::from(k.to_string()), SharedString::from(v.to_string()));
        let configs = vec![
            pair("maxmemory", "0"),
            pair("maxmemory-policy", "noeviction"),
            pair("zedis-no-such-option", "x"),
        ];
        let count = |g: &GroupedConfigs| g.buckets.iter().map(Vec::len).sum::<usize>() + g.others.len();

        let no_aliases = HashMap::new();
        let all = GroupedConfigs::build(&configs, &no_aliases, "", 7);
        assert_eq!(count(&all), 3, "an empty filter keeps everything");
        assert_eq!(
            (all.version, all.filter.as_str()),
            (7, ""),
            "the cache key is what it was built from"
        );
        // A name no group claims is not dropped: it lands in `others`.
        assert!(all.others.iter().any(|(k, _)| k.as_ref() == "zedis-no-such-option"));
        for (k, _) in &configs {
            match config_group_index(k) {
                Some(i) => assert!(
                    all.buckets[i].iter().any(|(name, _)| name == k),
                    "{k} is not in its group"
                ),
                None => assert!(all.others.iter().any(|(name, _)| name == k), "{k} is not in others"),
            }
        }

        let narrowed = GroupedConfigs::build(&configs, &no_aliases, "MaxMem", 7);
        assert_eq!(count(&narrowed), 2, "the filter matches names, whatever their case");
        assert_eq!(
            count(&GroupedConfigs::build(&configs, &no_aliases, "nothing-matches", 7)),
            0
        );

        // A parameter listed under one name is found by its other (#202).
        let configs = vec![pair("replica-read-only", "yes"), pair("maxmemory", "0")];
        let aliases = HashMap::from([(
            SharedString::from("replica-read-only"),
            vec![SharedString::from("slave-read-only")],
        )]);
        let by_alias = GroupedConfigs::build(&configs, &aliases, "SLAVE", 7);
        assert_eq!(count(&by_alias), 1);
        assert!(
            by_alias
                .buckets
                .iter()
                .flatten()
                .chain(&by_alias.others)
                .any(|(k, _)| k.as_ref() == "replica-read-only")
        );
    }

    #[test]
    fn config_kind_infers_from_value() {
        // yes/no → checkbox.
        assert!(matches!(config_kind("appendonly", "yes", false), ConfigKind::Bool));
        assert!(matches!(config_kind("appendonly", "no", false), ConfigKind::Bool));
        // Parseable number → numeric input.
        assert!(matches!(config_kind("maxmemory", "0", false), ConfigKind::Number));
        assert!(matches!(config_kind("databases", "16", false), ConfigKind::Number));
        // Paths / multi-segment / empty → plain text.
        assert!(matches!(config_kind("dir", "./", false), ConfigKind::Text));
        assert!(matches!(config_kind("save", "3600 1 300 100", false), ConfigKind::Text));
        assert!(matches!(config_kind("requirepass", "", false), ConfigKind::Text));
    }

    #[test]
    fn config_kind_catalog_wins_over_value() {
        // Known enum params resolve to Enum even when their value would
        // otherwise infer as Text (or a number).
        assert!(matches!(
            config_kind("maxmemory-policy", "noeviction", false),
            ConfigKind::Enum(_)
        ));
        assert!(matches!(config_kind("loglevel", "notice", false), ConfigKind::Enum(_)));
    }

    #[test]
    fn config_enum_options_lookup() {
        // Unknown keys fall through (→ value inference).
        assert!(config_enum_options("definitely-not-a-config", false).is_none());

        let fsync = config_enum_options("appendfsync", false).expect("appendfsync is a known enum");
        assert_eq!(fsync, &["everysec", "always", "no"]);

        // loglevel includes the easy-to-miss `nothing`.
        let loglevel = config_enum_options("loglevel", false).expect("loglevel is a known enum");
        assert!(loglevel.contains(&"nothing"));

        // tls-auth-clients was added after the initial catalog.
        let tls = config_enum_options("tls-auth-clients", false).expect("tls-auth-clients is a known enum");
        assert_eq!(tls, &["no", "yes", "optional"]);

        // The 8 stable eviction policies; Redis 8.6's two `lrm` ones only
        // when the floor says the server has them.
        let stable = config_enum_options("maxmemory-policy", false).expect("maxmemory-policy is a known enum");
        assert_eq!(stable.len(), 8);
        assert!(!stable.contains(&"allkeys-lrm"));
        let with_lrm = config_enum_options("maxmemory-policy", true).expect("maxmemory-policy is a known enum");
        assert_eq!(with_lrm.len(), 10);
        assert!(with_lrm.starts_with(stable), "the stable eight stay a prefix");
        assert!(with_lrm.ends_with(&["allkeys-lrm", "volatile-lrm"]));
    }

    #[test]
    fn build_config_diff_files_filters_and_aligns_rows() {
        let rows = vec![
            ("maxmemory".into(), "0".into(), "1024".into()),
            ("timeout".into(), "0".into(), "300".into()),
            ("save".into(), "3600\n1".into(), "".into()),
        ];

        assert!(build_config_diff_files(&rows, "missing").is_empty());

        let one = build_config_diff_files(&rows, "max");
        assert_eq!(one.len(), 1);
        assert_eq!((one[0].deletions(), one[0].additions()), (1, 1));

        let all = build_config_diff_files(&rows, "");
        assert_eq!(all.len(), 1);
        assert_eq!((all[0].deletions(), all[0].additions()), (3, 3));
        assert!(all[0].source_lines().any(|(_, text)| text.as_ref() == "save = 3600 1"));
    }

    #[test]
    fn format_config_display_value_humanizes_bytes_unlimited_and_save_rules() {
        assert_eq!(
            format_config_display_value("maxmemory", "0", "unlimited").as_deref(),
            Some("0 (unlimited)")
        );
        assert_eq!(
            format_config_display_value("maxmemory-clients", "0", "unlimited").as_deref(),
            Some("0 (unlimited)")
        );
        assert_eq!(
            format_config_display_value("auto-aof-rewrite-min-size", "67108864", "unlimited").as_deref(),
            Some("64 MB")
        );
        assert_eq!(
            format_config_display_value("client-query-buffer-limit", "1073741824", "unlimited").as_deref(),
            Some("1 GB")
        );
        assert_eq!(
            format_config_display_value("save", "3600 1 300 100 60 10000", "unlimited").as_deref(),
            Some("1h/1, 5m/100, 1m/10000")
        );
        assert_eq!(format_config_display_value("maxclients", "10000", "unlimited"), None);
        assert_eq!(format_config_display_value("save", "", "unlimited"), None);
        assert_eq!(format_config_display_value("save", "3600", "unlimited"), None);
    }
}
