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

//! The server form and the entry it edits: the form's values read into a
//! `RedisServer`, and the indexes its radios and selects are drawn at.

use super::*;
use std::fmt;
use std::net::Ipv6Addr;

/// Maximum number of `ProxyJump` hops permitted in an SSH jump chain.
pub const MAX_SSH_HOPS: usize = 4;

/// A single parsed `[user@]host[:port]` hop from an OpenSSH `-J` / `ProxyJump` list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSshJumpHop {
    pub user: Option<String>,
    pub host: String,
    pub port: Option<u16>,
    /// Original `host[:port]` portion without `user@`, used for session cache IDs.
    pub addr: String,
}

/// Validation failure for an `ssh_jump` / `ProxyJump` specification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SshJumpValidationError {
    EmptyHop,
    TooManyHops { count: usize, max: usize },
    InvalidHop(String),
}

impl fmt::Display for SshJumpValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyHop => write!(f, "SSH jump host list cannot contain empty hops"),
            Self::TooManyHops { count, max } => {
                write!(f, "SSH jump chain has {count} hops; at most {max} are supported")
            }
            Self::InvalidHop(hop) => {
                write!(f, "Invalid SSH jump hop \"{hop}\"; expected [user@]host[:port]")
            }
        }
    }
}

impl std::error::Error for SshJumpValidationError {}

fn is_valid_ipv6_literal(host: &str) -> bool {
    let ip_part = match host.split_once('%') {
        Some((ip, zone)) => {
            if zone.is_empty() || zone.contains(['[', ']', '%']) {
                return false;
            }
            ip
        }
        None => host,
    };
    ip_part.parse::<Ipv6Addr>().is_ok()
}

fn parse_single_ssh_hop(hop: &str) -> std::result::Result<ParsedSshJumpHop, SshJumpValidationError> {
    if hop.is_empty() {
        return Err(SshJumpValidationError::EmptyHop);
    }
    if hop.chars().any(|c| c.is_whitespace() || c.is_control()) || hop.eq_ignore_ascii_case("none") {
        return Err(SshJumpValidationError::InvalidHop(hop.to_string()));
    }
    let (user, addr) = match hop.split_once('@') {
        Some((u, a)) => {
            if u.is_empty() || a.is_empty() || a.contains('@') || u.contains([':', '[', ']', '/']) {
                return Err(SshJumpValidationError::InvalidHop(hop.to_string()));
            }
            (Some(u.to_string()), a)
        }
        None => (None, hop),
    };
    if addr.contains(['/', '?', '#']) {
        return Err(SshJumpValidationError::InvalidHop(hop.to_string()));
    }

    let (host, port) = if let Some(rest) = addr.strip_prefix('[') {
        let Some((inner, tail)) = rest.split_once(']') else {
            return Err(SshJumpValidationError::InvalidHop(hop.to_string()));
        };
        if inner.is_empty() || !is_valid_ipv6_literal(inner) {
            return Err(SshJumpValidationError::InvalidHop(hop.to_string()));
        }
        let port = if tail.is_empty() {
            None
        } else {
            let Some(port_str) = tail.strip_prefix(':') else {
                return Err(SshJumpValidationError::InvalidHop(hop.to_string()));
            };
            let parsed = port_str
                .parse::<u16>()
                .ok()
                .filter(|&p| p > 0)
                .ok_or_else(|| SshJumpValidationError::InvalidHop(hop.to_string()))?;
            Some(parsed)
        };
        (inner.to_string(), port)
    } else {
        if addr.contains(['[', ']']) {
            return Err(SshJumpValidationError::InvalidHop(hop.to_string()));
        }
        match addr.matches(':').count() {
            0 => (addr.to_string(), None),
            1 => {
                let Some((h, port_str)) = addr.split_once(':') else {
                    return Err(SshJumpValidationError::InvalidHop(hop.to_string()));
                };
                if h.is_empty() {
                    return Err(SshJumpValidationError::InvalidHop(hop.to_string()));
                }
                let parsed = port_str
                    .parse::<u16>()
                    .ok()
                    .filter(|&p| p > 0)
                    .ok_or_else(|| SshJumpValidationError::InvalidHop(hop.to_string()))?;
                (h.to_string(), Some(parsed))
            }
            _ => {
                if !is_valid_ipv6_literal(addr) {
                    return Err(SshJumpValidationError::InvalidHop(hop.to_string()));
                }
                (addr.to_string(), None)
            }
        }
    };

    Ok(ParsedSshJumpHop {
        user,
        host,
        port,
        addr: addr.to_string(),
    })
}

/// Parse and validate an OpenSSH `-J` / `ProxyJump` specification
/// (`[user@]host[:port][,...]`, or `none` case-insensitive).
///
/// Returns an empty `Vec` when `spec` is blank or `none`.
pub fn parse_ssh_jump_spec(spec: &str) -> std::result::Result<Vec<ParsedSshJumpHop>, SshJumpValidationError> {
    let trimmed = spec.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
        return Ok(Vec::new());
    }
    let raw_hops: Vec<&str> = trimmed.split(',').collect();
    let mut hops = Vec::with_capacity(raw_hops.len());
    for raw in &raw_hops {
        let hop = raw.trim();
        if hop.is_empty() {
            return Err(SshJumpValidationError::EmptyHop);
        }
        hops.push(parse_single_ssh_hop(hop)?);
    }
    if hops.len() > MAX_SSH_HOPS {
        return Err(SshJumpValidationError::TooManyHops {
            count: hops.len(),
            max: MAX_SSH_HOPS,
        });
    }
    Ok(hops)
}

/// Validate an `ssh_jump` field value (blank and `none` are valid).
pub fn validate_ssh_jump(spec: &str) -> std::result::Result<(), SshJumpValidationError> {
    parse_ssh_jump_spec(spec).map(|_| ())
}

/// Preset tag color keys, ordered to match the RadioGroup option list.
/// Index 0 = "none" (no chip rendered).
/// Tag color preset keys, ordered Local → Dev → UAT → Prod → Archive.
/// Environment presets offered in the server form, paired 1:1 with
/// [`TAG_ENV_LABELS`] by index. `magenta` is the production / high-risk
/// color (see [`RedisServer::is_high_risk_tag`]). Retired keys (`sky`,
/// `slate`, `green`, `red`, ...) are no longer offered but still render via
/// `canonical_tag_key`, so older servers keep their colored chip.
pub const TAG_COLOR_PRESETS: &[&str] = &["none", "teal", "purple", "magenta"];

fn tag_color_from_form_value(form_value: Option<&str>) -> Option<String> {
    let raw = form_value?.trim();
    if raw.is_empty() {
        return None;
    }
    // Form may pass either the index (RadioGroup) or the preset key (existing config).
    if let Ok(idx) = raw.parse::<usize>() {
        let key = *TAG_COLOR_PRESETS.get(idx)?;
        if key == "none" {
            return None;
        }
        return Some(key.to_string());
    }
    if raw == "none" {
        return None;
    }
    Some(raw.to_string())
}

/// The server form's *Write lock* choice, by the index of the option the
/// form shows — follow the tag (`None`), locked, unlocked — or by the word;
/// also `true` / `false`, which is what an older config or an import says.
pub(super) fn write_lock_from_form_value(form_value: Option<&str>) -> Option<bool> {
    match form_value.map(str::trim) {
        Some("1") | Some("locked") | Some("true") => Some(true),
        Some("2") | Some("unlocked") | Some("false") => Some(false),
        _ => None,
    }
}

/// The server form's one *Writes* choice, by option index — follow the tag,
/// allowed, locked, read-only — as `(readonly, write_lock)`. Read-only wins
/// whatever the lock says, and every other choice leaves it unset.
pub(super) fn writes_from_form_value(choice: &str) -> (Option<bool>, Option<bool>) {
    match choice.trim() {
        "1" | "allowed" => (None, Some(false)),
        "2" | "locked" => (None, Some(true)),
        "3" | "readonly" => (Some(true), None),
        _ => (None, None),
    }
}

/// The form index for the stored pair, in the order [`writes_from_form_value`]
/// reads: read-only first, since it is the stronger answer.
pub fn writes_index(readonly: Option<bool>, write_lock: Option<bool>) -> usize {
    if readonly.unwrap_or(false) {
        return 3;
    }
    match write_lock {
        None => 0,
        Some(false) => 1,
        Some(true) => 2,
    }
}

pub fn tag_color_index(value: Option<&str>) -> usize {
    let Some(v) = value else { return 0 };
    TAG_COLOR_PRESETS.iter().position(|k| *k == v).unwrap_or(0)
}

/// User-facing environment names for the server form's single "Environment"
/// select, index-aligned with [`TAG_COLOR_PRESETS`] (None→none, Dev→teal,
/// UAT→purple, Prod→magenta). These double as the persisted display tag, so
/// they are intentionally kept as stable English identifiers (not localized)
/// — like the color preset keys they pair with.
pub const TAG_ENV_LABELS: &[&str] = &["None", "Dev", "UAT", "Prod"];

/// Display label for a canonical tag-color preset key (e.g. `magenta` → `Prod`).
/// Returns `None` for `none`/unknown so a server with no environment stays
/// unlabeled.
fn env_label_for_key(key: &str) -> Option<&'static str> {
    let idx = TAG_COLOR_PRESETS.iter().position(|k| *k == key)?;
    let label = *TAG_ENV_LABELS.get(idx)?;
    (label != "None").then_some(label)
}

impl RedisServer {
    pub fn from_form_data(id: &str, data: &IndexMap<String, String>) -> Self {
        let get_str = |k: &str| data.get(k).map(|s| s.trim().to_string()).filter(|s| !s.is_empty());

        let get_parsed = |k: &str| get_str(k).and_then(|s| s.parse().ok());

        let get_bool = |k: &str| get_str(k).map(|s| s == "true" || s == "1");
        let redis_url = parse_url(get_str("host").unwrap_or_default());
        // The form's one *Writes* choice, or — from an older form, an import
        // or a script — the two fields it stands for.
        let (readonly, write_lock) = match get_str("writes") {
            Some(choice) => writes_from_form_value(&choice),
            None => (
                get_bool("readonly"),
                write_lock_from_form_value(get_str("write_lock").as_deref()),
            ),
        };
        let mut username = get_str("username");
        if username.is_none() && !redis_url.username.is_empty() {
            username = Some(redis_url.username.clone());
        }
        let mut password = get_str("password");
        if password.is_none() && redis_url.password.is_some() {
            password = redis_url.password.clone();
        }
        let mut tls = get_bool("tls");
        if redis_url.tls {
            tls = Some(true);
        }

        Self {
            id: id.to_string(),

            name: get_str("name").unwrap_or_default(),
            host: redis_url.host,
            // A port written in the host (`redis://h:6380`, `h:6380`) is
            // the one meant: the Port field holds 6379 before anyone types
            // there, and while it won, a pasted URI's port was dropped.
            port: redis_url.port.or_else(|| get_parsed("port")).unwrap_or(6379),

            username,
            password,
            master_name: get_str("master_name"),
            sentinel_username: get_str("sentinel_username"),
            sentinel_password: get_str("sentinel_password"),
            description: get_str("description"),
            updated_at: None,
            // Only the web form has a `shared` box, and it always says one
            // thing or the other: ticked is everyone's, unticked is "private
            // to me", which the bridge turns into the name of whoever is
            // signed in. No box at all (the desktop form) says nothing — the
            // desktop's save then carries over the owner the stored entry had.
            owner: get_bool("shared")
                .map(|shared| if shared { Self::OWNER_SHARED } else { Self::OWNER_SELF }.to_string()),

            tls_server_name: get_str("tls_server_name"),
            client_cert: get_str("client_cert"),
            client_key: get_str("client_key"),
            client_key_passphrase: get_str("client_key_passphrase"),
            root_cert: get_str("root_cert"),

            ssh_addr: get_str("ssh_addr"),
            ssh_username: get_str("ssh_username"),
            ssh_password: get_str("ssh_password"),
            ssh_key: get_str("ssh_key"),
            ssh_key_passphrase: get_str("ssh_key_passphrase"),
            ssh_jump: get_str("ssh_jump"),

            server_type: get_parsed("server_type").map(|s| s as usize),
            cluster_read_replicas: get_bool("cluster_read_replicas"),
            resp3: get_str("resp3").and_then(|s| match s.as_str() {
                "1" | "true" | "resp3" => Some(true),
                _ => None,
            }),

            tls,
            insecure: get_bool("insecure"),
            ssh_tunnel: get_bool("ssh_tunnel"),
            readonly,
            databases: get_str("databases")
                .and_then(|s| s.parse::<usize>().ok())
                .filter(|&n| n > 0),
            // No `> 0` filter here, unlike every other numeric override:
            // DB 0 is a real (and the most common) pin, so clearing the
            // field is the only way to unset it.
            default_db: get_str("default_db").and_then(|s| s.parse::<u16>().ok()),
            connection_timeout: get_str("connection_timeout")
                .and_then(|s| s.parse::<u64>().ok())
                .filter(|&n| n > 0),
            response_timeout: get_str("response_timeout")
                .and_then(|s| s.parse::<u64>().ok())
                .filter(|&n| n > 0),
            key_separator: get_str("key_separator"),
            key_scan_count: get_str("key_scan_count")
                .and_then(|s| s.parse::<usize>().ok())
                .filter(|&n| n > 0),
            max_key_tree_depth: get_str("max_key_tree_depth")
                .and_then(|s| s.parse::<usize>().ok())
                .filter(|&n| n > 0),
            auto_expand_threshold: get_str("auto_expand_threshold")
                .and_then(|s| s.parse::<usize>().ok())
                .filter(|&n| n > 0),
            // Radio index: 0 = inherit global, 1 = show, 2 = hide.
            show_key_tree_ttl: get_str("show_key_tree_ttl").and_then(|s| match s.as_str() {
                "1" | "true" | "show" => Some(true),
                "2" | "false" | "hide" => Some(false),
                _ => None,
            }),
            // The environment select is the single source of truth: derive the
            // display tag from the chosen preset rather than a separate
            // free-text field.
            tag: tag_color_from_form_value(get_str("tag_color").as_deref())
                .as_deref()
                .and_then(env_label_for_key)
                .map(String::from),
            tag_color: tag_color_from_form_value(get_str("tag_color").as_deref()),
            require_confirm_writes: get_bool("require_confirm_writes"),
            alerts_enabled: get_bool("alerts_enabled"),
            write_lock,
            group: get_str("group"),
            // sort_order is owned by reorder buttons / drag-drop, not
            // the edit form. Preserve the existing value (the caller
            // fills it in via `upsert_server`).
            sort_order: None,
        }
    }

    /// Form radio index for `show_key_tree_ttl`: 0 inherit / 1 show / 2 hide.
    pub fn show_key_tree_ttl_form_index(&self) -> usize {
        match self.show_key_tree_ttl {
            None => 0,
            Some(true) => 1,
            Some(false) => 2,
        }
    }

    /// Form radio index for `resp3`: 0 RESP2 (default) / 1 RESP3.
    pub fn resp3_form_index(&self) -> usize {
        usize::from(self.uses_resp3())
    }
}

/// What pasting `text` into the server form's Host field fills in, as
/// `(field, value)` pairs under the names [`RedisServer::from_form_data`]
/// reads — or `None` when the paste is only a host and goes in as it is.
///
/// A connection string (`redis://`, `rediss://`, `valkey://`, `valkeys://`)
/// fills what it names: the host, the port, TLS (the scheme says it either
/// way), and the username, password, database and RESP3 only where it
/// carries them, so a URI without a password leaves a typed one alone. A
/// bare `host:port` (`10.0.0.5:6380`, `[::1]:6380`) splits into the two.
/// `name` is offered too, as the host; the form takes it only while its
/// Name is empty.
pub fn form_fields_from_pasted_host(text: &str) -> Option<Vec<(&'static str, String)>> {
    let text = text.trim();
    if is_connection_uri(text) {
        let server = RedisServer::from_import_uri(text).ok()?;
        let mut fields = vec![
            ("name", server.host.clone()),
            ("host", server.host),
            ("port", server.port.to_string()),
            ("tls", server.tls.unwrap_or(false).to_string()),
        ];
        fields.extend(server.username.map(|u| ("username", u)));
        fields.extend(server.password.map(|p| ("password", p)));
        fields.extend(server.default_db.map(|db| ("default_db", db.to_string())));
        if server.resp3 == Some(true) {
            fields.push(("resp3", "1".to_string()));
        }
        return Some(fields);
    }
    // `host:port`, the port given: one colon, or a bracketed IPv6 literal
    // (a bare one is all colons and all host). Anything with a path, a user
    // or a space is not an address, and is left for the field to hold.
    if text.contains(['/', '@']) || text.contains(char::is_whitespace) {
        return None;
    }
    if !text.starts_with('[') && text.matches(':').count() != 1 {
        return None;
    }
    let (host, port) = split_host_port(text)?;
    if host.is_empty() {
        return None;
    }
    Some(vec![
        ("name", host.to_string()),
        ("host", host.to_string()),
        ("port", port.to_string()),
    ])
}

#[cfg(test)]
mod ssh_jump_tests {
    use super::{MAX_SSH_HOPS, ParsedSshJumpHop, SshJumpValidationError, parse_ssh_jump_spec, validate_ssh_jump};

    #[test]
    fn accepts_blank_none_and_valid_multi_hop_specs() {
        assert_eq!(parse_ssh_jump_spec(""), Ok(Vec::new()));
        assert_eq!(parse_ssh_jump_spec("   "), Ok(Vec::new()));
        assert_eq!(parse_ssh_jump_spec("none"), Ok(Vec::new()));
        assert_eq!(parse_ssh_jump_spec(" NONE "), Ok(Vec::new()));

        let hops = parse_ssh_jump_spec("user@bastion1, bastion2:2222, [::1]:2200, 2001:db8::1").expect("4 valid hops");
        assert_eq!(hops.len(), MAX_SSH_HOPS);
        assert_eq!(
            hops[0],
            ParsedSshJumpHop {
                user: Some("user".into()),
                host: "bastion1".into(),
                port: None,
                addr: "bastion1".into(),
            }
        );
        assert_eq!(
            hops[1],
            ParsedSshJumpHop {
                user: None,
                host: "bastion2".into(),
                port: Some(2222),
                addr: "bastion2:2222".into(),
            }
        );
        assert_eq!(
            hops[2],
            ParsedSshJumpHop {
                user: None,
                host: "::1".into(),
                port: Some(2200),
                addr: "[::1]:2200".into(),
            }
        );
        assert_eq!(
            hops[3],
            ParsedSshJumpHop {
                user: None,
                host: "2001:db8::1".into(),
                port: None,
                addr: "2001:db8::1".into(),
            }
        );
        assert!(validate_ssh_jump("ops@[fe80::1%en0]:22").is_ok());
    }

    #[test]
    fn rejects_empty_hops_excess_hops_and_invalid_syntax() {
        for empty in ["a,,b", ",a", "a,", "a, ,b", ","] {
            assert_eq!(
                validate_ssh_jump(empty),
                Err(SshJumpValidationError::EmptyHop),
                "expected EmptyHop for {empty:?}"
            );
        }

        assert_eq!(
            validate_ssh_jump("a,b,c,d,e"),
            Err(SshJumpValidationError::TooManyHops { count: 5, max: 4 })
        );

        for bad in [
            "@bastion",
            "user@",
            "a@b@c",
            "user:22@bastion",
            "bastion:",
            "bastion:0",
            "bastion:65536",
            "bastion:abc",
            ":22",
            "[::1",
            "[::1]:0",
            "[::1]foo",
            "[not-ipv6]",
            "a:b:c",
            "bad host",
            "ssh://bastion",
            "a,none",
            "none,a",
        ] {
            assert!(
                matches!(validate_ssh_jump(bad), Err(SshJumpValidationError::InvalidHop(_))),
                "expected InvalidHop for {bad:?}"
            );
        }
    }
}
