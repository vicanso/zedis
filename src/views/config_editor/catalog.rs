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

//! Static configuration metadata for [`super::ZedisConfigEditor`]: known
//! enum option catalogs, parameter grouping, value type inference, and
//! human-readable display formatting.

use gpui::SharedString;
use std::collections::HashMap;

/// Editing control inferred for a config value. A curated catalog of known
/// enum parameters (by name) is consulted first; otherwise the type is guessed
/// from the current value: `yes`/`no` → checkbox, a parseable number → numeric
/// input, anything else → plain text.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum ConfigKind {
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
pub(super) fn config_enum_options(key: &str, lrm: bool) -> Option<&'static [&'static str]> {
    let opts: &[&str] = match key {
        "maxmemory-policy" if lrm => MAXMEMORY_POLICIES,
        "maxmemory-policy" => &MAXMEMORY_POLICIES[..STABLE_MAXMEMORY_POLICIES],
        "appendfsync" => &["everysec", "always", "no"],
        "loglevel" => &["debug", "verbose", "notice", "warning", "nothing"],
        "tls-auth-clients" => &["no", "yes", "optional"],
        "tls-auth-clients-user" => &["off", "CN"],
        "repl-diskless-load" => &["disabled", "on-empty-db", "swapdb"],
        "sanitize-dump-payload" => &["no", "yes", "clients"],
        "propagation-error-behavior" => &["ignore", "panic", "panic-on-replicas"],
        "cluster-preferred-endpoint-type" => &["ip", "hostname", "unknown-endpoint"],
        "supervised" => &["no", "upstart", "systemd", "auto"],
        "oom-score-adj" => &["no", "yes", "relative", "absolute"],
        "acl-pubsub-default" => &["resetchannels", "allchannels"],
        "key-memory-histograms" | "cluster-slot-stats-enabled" => &["no", "yes"],
        "search-on-oom" => &["IGNORE", "FAIL", "RETURN"],
        "search-default-scorer" => &[
            "BM25STD",
            "BM25",
            "TFIDF",
            "TFIDF.DOCNORM",
            "DISMAX",
            "DOCSCORE",
            "HAMMING",
        ],
        "syslog-facility" => &[
            "user", "local0", "local1", "local2", "local3", "local4", "local5", "local6", "local7",
        ],
        // yes/no/local tri-state guards — not plain booleans.
        "enable-protected-configs" | "enable-debug-command" | "enable-module-command" => &["no", "yes", "local"],
        _ => return None,
    };
    Some(opts)
}

pub(super) fn config_kind(key: &str, value: &str, lrm: bool) -> ConfigKind {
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
pub(super) struct ConfigGroup {
    pub(super) label: &'static str,
    pub(super) desc_key: &'static str,
    pub(super) prefixes: &'static [&'static str],
}

/// Groups in display order. Prefixes are chosen specific enough to avoid
/// cross-group collisions (e.g. `set-max` not `set-`, so `set-proc-title`
/// doesn't land in data types).
/// Order: the parameters people most often view/tune first (memory,
/// persistence, network, security, replication, logging, latency), then the
/// situational/advanced groups (cluster, TLS, active defrag, data-type
/// tuning, scripting). The "others" bucket always renders after all of these.
pub(super) const CONFIG_GROUPS: &[ConfigGroup] = &[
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

/// The config list as the page draws it: narrowed by the filter box, bucketed
/// into [`CONFIG_GROUPS`] order, the rest in `others`.
pub(super) struct GroupedConfigs {
    /// What it was built from: the filter text and `configs_version`.
    pub(super) filter: String,
    pub(super) version: u64,
    pub(super) buckets: Vec<Vec<(SharedString, SharedString)>>,
    pub(super) others: Vec<(SharedString, SharedString)>,
}

impl GroupedConfigs {
    /// A parameter is kept when the filter is in its name or in one of its
    /// aliases: the row lists one name, and the other is just as much its own.
    pub(super) fn build(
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
pub(super) fn config_group_index(key: &str) -> Option<usize> {
    CONFIG_GROUPS
        .iter()
        .position(|g| g.prefixes.iter().any(|p| key.starts_with(p)))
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
pub(super) fn format_config_display_value(key: &str, raw: &str, unlimited_label: &str) -> Option<String> {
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

#[cfg(test)]
mod tests {
    use super::{
        ConfigKind, GroupedConfigs, config_enum_options, config_group_index, config_kind, format_config_display_value,
    };
    use crate::views::config_doc::config_doc;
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
        assert!(matches!(
            config_kind("key-memory-histograms", "no", false),
            ConfigKind::Enum(_)
        ));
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
    fn config_enum_options_covers_redis_8_4_and_8_6_parameters() {
        assert_eq!(
            config_enum_options("key-memory-histograms", false),
            Some(&["no", "yes"][..])
        );
        assert_eq!(
            config_enum_options("cluster-slot-stats-enabled", false),
            Some(&["no", "yes"][..])
        );
        assert_eq!(
            config_enum_options("tls-auth-clients-user", false),
            Some(&["off", "CN"][..])
        );
        assert_eq!(
            config_enum_options("search-on-oom", false),
            Some(&["IGNORE", "FAIL", "RETURN"][..])
        );
        assert_eq!(
            config_enum_options("search-default-scorer", false),
            Some(
                &[
                    "BM25STD",
                    "BM25",
                    "TFIDF",
                    "TFIDF.DOCNORM",
                    "DISMAX",
                    "DOCSCORE",
                    "HAMMING"
                ][..]
            )
        );
    }

    #[test]
    fn config_docs_cover_redis_8_4_through_8_8_entries_in_both_locales() {
        let keys = [
            "slowlog-entry-max-argc",
            "slowlog-entry-max-string-len",
            "key-memory-histograms",
            "cluster-slot-stats-enabled",
            "tls-auth-clients-user",
            "stream-idmp-duration",
            "stream-idmp-maxsize",
            "aof-load-corrupt-tail-max-size",
            "lookahead",
            "search-on-oom",
            "search-default-scorer",
        ];
        for key in keys {
            for zh in [false, true] {
                let doc = config_doc(key, zh).unwrap_or_else(|| panic!("missing doc for {key} (zh={zh})"));
                assert!(!doc.trim().is_empty(), "empty doc for {key} (zh={zh})");
            }
        }
        for zh in [false, true] {
            let notify = config_doc("notify-keyspace-events", zh).expect("notify-keyspace-events doc");
            for token in [
                "__subkeyspace@",
                "__subkeyevent@",
                "__subkeyspaceitem@",
                "__subkeyspaceevent@",
            ] {
                assert!(
                    notify.contains(token),
                    "notify-keyspace-events missing {token} (zh={zh})"
                );
            }
        }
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
