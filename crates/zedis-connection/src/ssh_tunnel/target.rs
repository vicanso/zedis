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

//! Where a tunnel goes and as whom: the form's values, with the blanks filled
//! from `~/.ssh/config` the way `ssh` itself would, `ProxyJump` chains included.

use super::super::config::{MAX_SSH_HOPS, parse_ssh_jump_spec};
use super::*;

/// Credentials entered in the connection form (never from `~/.ssh/config`),
/// used as defaults for jump hops after per-hop `~/.ssh/config` resolution.
struct FormSshCredentials {
    key: String,
    password: String,
    key_passphrase: String,
}

/// Where a tunnel session goes and how it authenticates, once
/// `~/.ssh/config` has filled in what the form left blank.
#[derive(Debug, Clone)]
pub(crate) struct SshTarget {
    /// `host[:port]` as configured — the alias looked up in ssh config and,
    /// with the user, the session-cache key.
    pub addr: String,
    /// The host actually dialed: `HostName` from ssh config, else the alias.
    pub host: String,
    pub port: u16,
    pub user: String,
    pub key: String,
    pub password: String,
    pub key_passphrase: String,
    /// `key` came from ssh config's `IdentityFile`, not the form.
    pub key_from_config: bool,
    /// Ordered `ProxyJump` hops from outermost (dialed over TCP first) to
    /// innermost (which forwards to `self`).
    pub jumps: Vec<SshTarget>,
    /// What ssh config contributed, as `Option=value` notes — the
    /// diagnostics detail line, so nothing applies invisibly.
    pub from_config: Vec<String>,
}

impl SshTarget {
    /// Session-cache key: `user@addr`, with every jump hop appended in chain
    /// order so direct and multi-hop jumped sessions never share an entry.
    pub fn cache_id(&self) -> String {
        let mut id = format!("{}@{}", self.user, self.addr);
        for jump in &self.jumps {
            id.push_str(&format!(" via {}@{}", jump.user, jump.addr));
        }
        id
    }
}

/// The tunnel endpoint for `config`: the form's values, with `~/.ssh/config`
/// filling in `HostName` / `User` / `Port` / `IdentityFile` / `ProxyJump`
/// where the form is blank — read the way `ssh` itself reads it, and only
/// where it applies.
pub(crate) fn resolve_ssh_target(config: &RedisServer) -> Result<SshTarget> {
    resolve_ssh_target_with(config, user_ssh_config().as_deref())
}

/// [`resolve_ssh_target`] against a given ssh config text (`None` = no
/// file), so tests never depend on the machine's own `~/.ssh/config`.
pub(crate) fn resolve_ssh_target_with(config: &RedisServer, ssh_config: Option<&str>) -> Result<SshTarget> {
    let addr = config.ssh_addr.clone().unwrap_or_default();
    let form_creds = FormSshCredentials {
        key: config.ssh_key.clone().unwrap_or_default(),
        password: config.ssh_password.clone().unwrap_or_default(),
        key_passphrase: config.ssh_key_passphrase.clone().unwrap_or_default(),
    };
    let mut target = ssh_target_from_addr(
        &addr,
        config.ssh_username.clone().unwrap_or_default(),
        form_creds.key.clone(),
        form_creds.password.clone(),
        form_creds.key_passphrase.clone(),
    );
    let target_alias = target.host.clone();
    let form_jump = config
        .ssh_jump
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);
    let config_jump = apply_ssh_config_fields(&mut target, ssh_config, form_jump.is_none());
    let (jump_spec, from_ssh_config) = match form_jump {
        Some(spec) => (Some(spec), false),
        None => (config_jump, true),
    };
    if let Some(spec) = jump_spec {
        let mut active_aliases = vec![target_alias.to_ascii_lowercase()];
        target.jumps = resolve_jump_chain(
            &spec,
            &form_creds,
            &target,
            ssh_config,
            from_ssh_config,
            &mut active_aliases,
        )?;
    }
    Ok(target)
}

fn ssh_target_from_addr(addr: &str, user: String, key: String, password: String, key_passphrase: String) -> SshTarget {
    // Port 0 stands for "none given", so ssh config's `Port` can apply.
    let (host, port) = split_host_port_or(addr, 0);
    SshTarget {
        addr: addr.trim().to_string(),
        host: host.to_string(),
        port,
        user,
        key,
        password,
        key_passphrase,
        key_from_config: false,
        jumps: Vec::new(),
        from_config: Vec::new(),
    }
}

/// Resolve an OpenSSH `-J` / `ProxyJump` chain (`[user@]host[:port][,...]`,
/// or `none`) into ordered [`SshTarget`] hops from outermost to innermost.
///
/// Each hop is resolved independently against `~/.ssh/config` (`HostName`,
/// `User`, `Port`, `IdentityFile`), then falls back to the form credentials
/// and `base`'s resolved user/credentials where still blank. Only the
/// outermost hop in a chain consults its own `~/.ssh/config` `ProxyJump`
/// (mirroring OpenSSH `ssh -J a,b`, where `-J a` overrides `b`'s
/// `ProxyJump`), with cycle detection against `active_aliases` and a hard
/// ceiling of [`MAX_SSH_HOPS`].
fn resolve_jump_chain(
    spec: &str,
    form_creds: &FormSshCredentials,
    base: &SshTarget,
    ssh_config: Option<&str>,
    from_ssh_config: bool,
    active_aliases: &mut Vec<String>,
) -> Result<Vec<SshTarget>> {
    let parsed = parse_ssh_jump_spec(spec).map_err(|e| Error::Invalid { message: e.to_string() })?;
    if parsed.is_empty() {
        return Ok(Vec::new());
    }
    if from_ssh_config {
        for next in &parsed {
            let next_alias = next.host.to_ascii_lowercase();
            if active_aliases.contains(&next_alias) {
                return Err(Error::Invalid {
                    message: format!("SSH ProxyJump configuration contains a loop involving '{}'", next.host),
                });
            }
        }
    }

    let mut chain = Vec::with_capacity(parsed.len());
    for (idx, hop_spec) in parsed.into_iter().enumerate() {
        let mut hop = SshTarget {
            addr: hop_spec.addr,
            host: hop_spec.host.clone(),
            port: hop_spec.port.unwrap_or(0),
            user: hop_spec.user.unwrap_or_default(),
            key: form_creds.key.clone(),
            password: form_creds.password.clone(),
            key_passphrase: form_creds.key_passphrase.clone(),
            key_from_config: false,
            jumps: Vec::new(),
            from_config: Vec::new(),
        };
        let nested_jump = apply_ssh_config_fields(&mut hop, ssh_config, idx == 0);
        if hop.user.is_empty() {
            hop.user = base.user.clone();
        }
        if hop.key.is_empty() && hop.password.is_empty() {
            hop.key = base.key.clone();
            hop.password = base.password.clone();
            hop.key_passphrase = base.key_passphrase.clone();
            hop.key_from_config = base.key_from_config;
        }
        if let Some(nested_spec) = nested_jump {
            let hop_alias = hop_spec.host.to_ascii_lowercase();
            active_aliases.push(hop_alias);
            let nested = resolve_jump_chain(&nested_spec, form_creds, &hop, ssh_config, true, active_aliases);
            active_aliases.pop();
            chain.extend(nested?);
        }
        chain.push(hop);
        if chain.len() > MAX_SSH_HOPS {
            return Err(Error::Invalid {
                message: format!(
                    "SSH ProxyJump chain has {} hops; at most {MAX_SSH_HOPS} are supported",
                    chain.len()
                ),
            });
        }
    }
    Ok(chain)
}

/// Fill `target`'s blanks from the ssh config block(s) matching its alias,
/// returning any `ProxyJump` value when `read_proxy_jump` is true.
fn apply_ssh_config_fields(
    target: &mut SshTarget,
    ssh_config: Option<&str>,
    read_proxy_jump: bool,
) -> Option<String> {
    let alias = target.host.clone();
    let found = ssh_config
        .map(|text| ssh_config_lookup(text, &alias))
        .unwrap_or_default();
    if let Some(name) = found.host_name {
        target.host = strip_ipv6_brackets(&name).to_string();
        target.from_config.push(format!("HostName={name}"));
    }
    if target.port == 0
        && let Some(port) = found.port
    {
        target.port = port;
        target.from_config.push(format!("Port={port}"));
    }
    if target.user.is_empty()
        && let Some(user) = found.user
    {
        target.from_config.push(format!("User={user}"));
        target.user = user;
    }
    if target.key.is_empty()
        && target.password.is_empty()
        && let Some(file) = found.identity_file
    {
        let expanded = expand_identity_file(&file, get_home_dir().as_deref(), &alias);
        target.from_config.push(format!("IdentityFile={expanded}"));
        target.key = expanded;
        target.key_from_config = true;
    }
    let jump_spec = if read_proxy_jump {
        if let Some(jump) = found.proxy_jump {
            target.from_config.push(format!("ProxyJump={jump}"));
            Some(jump)
        } else {
            None
        }
    } else {
        None
    };
    if target.port == 0 {
        target.port = 22;
    }
    jump_spec
}

/// `~/.ssh/config`, when there is a home directory to find it in (the
/// sandboxed build has none) and the file exists. Read afresh on every
/// resolution, so an edit applies to the next connection. Read-only, like
/// the system known_hosts.
pub(crate) fn user_ssh_config() -> Option<String> {
    let path = get_home_dir()?.join(".ssh").join("config");
    std::fs::read_to_string(path).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tunnel(addr: &str) -> RedisServer {
        RedisServer {
            ssh_tunnel: Some(true),
            ssh_addr: Some(addr.to_string()),
            ..Default::default()
        }
    }

    const MULTI_HOP_CONFIG: &str = r#"
Host prod
    HostName 10.0.0.5
    User ops
    Port 2222
    IdentityFile /keys/prod
    ProxyJump b1,b2,b3

Host b1
    HostName 192.0.2.1
    User jump1
    Port 2201
    IdentityFile /keys/b1
    ProxyJump none

Host b2
    HostName 192.0.2.2
    User jump2
    Port 2202
    IdentityFile /keys/b2

Host b3
    HostName 192.0.2.3

Host direct
    HostName 10.0.0.9
    ProxyJump none

Host *
    User fallback
    IdentityFile /keys/default
    ProxyJump ignored-default
"#;

    #[test]
    fn resolves_multi_hop_chain_and_per_hop_ssh_config() {
        let target = resolve_ssh_target_with(&tunnel("prod"), Some(MULTI_HOP_CONFIG)).expect("resolve prod");
        assert_eq!(
            (target.host.as_str(), target.port, target.user.as_str()),
            ("10.0.0.5", 2222, "ops")
        );
        assert_eq!(target.key, "/keys/prod");
        assert_eq!(target.jumps.len(), 3);

        assert_eq!(
            (
                target.jumps[0].host.as_str(),
                target.jumps[0].port,
                target.jumps[0].user.as_str(),
                target.jumps[0].key.as_str()
            ),
            ("192.0.2.1", 2201, "jump1", "/keys/b1")
        );
        assert_eq!(
            (
                target.jumps[1].host.as_str(),
                target.jumps[1].port,
                target.jumps[1].user.as_str(),
                target.jumps[1].key.as_str()
            ),
            ("192.0.2.2", 2202, "jump2", "/keys/b2")
        );
        // `b3` has only HostName; User and IdentityFile come from `Host *`,
        // Port defaults to 22.
        assert_eq!(
            (
                target.jumps[2].host.as_str(),
                target.jumps[2].port,
                target.jumps[2].user.as_str(),
                target.jumps[2].key.as_str()
            ),
            ("192.0.2.3", 22, "fallback", "/keys/default")
        );
        assert_eq!(
            target.cache_id(),
            "ops@prod via jump1@b1 via jump2@b2 via fallback@b3"
        );
    }

    #[test]
    fn proxy_jump_none_clears_jumps_and_form_overrides_config() {
        // `ProxyJump none` in `~/.ssh/config` stops `Host *` ProxyJump inheritance.
        let direct = resolve_ssh_target_with(&tunnel("direct"), Some(MULTI_HOP_CONFIG)).expect("resolve direct");
        assert!(direct.jumps.is_empty());
        assert!(direct.from_config.iter().all(|n| !n.starts_with("ProxyJump=")));

        // Form `none` (case-insensitive) overrides config's `ProxyJump b1,b2,b3`.
        let mut override_none = tunnel("prod");
        override_none.ssh_jump = Some("NONE".into());
        let resolved = resolve_ssh_target_with(&override_none, Some(MULTI_HOP_CONFIG)).expect("override none");
        assert!(resolved.jumps.is_empty());
        assert!(resolved.from_config.iter().all(|n| !n.starts_with("ProxyJump=")));

        // Form chain overrides config chain while still expanding hop aliases.
        let mut override_chain = tunnel("prod");
        override_chain.ssh_jump = Some("alice@b1:2299,b2".into());
        let resolved = resolve_ssh_target_with(&override_chain, Some(MULTI_HOP_CONFIG)).expect("override chain");
        assert_eq!(resolved.jumps.len(), 2);
        assert_eq!(
            (
                resolved.jumps[0].host.as_str(),
                resolved.jumps[0].port,
                resolved.jumps[0].user.as_str()
            ),
            ("192.0.2.1", 2299, "alice")
        );
        assert_eq!(
            (
                resolved.jumps[1].host.as_str(),
                resolved.jumps[1].port,
                resolved.jumps[1].user.as_str()
            ),
            ("192.0.2.2", 2202, "jump2")
        );
        assert_eq!(resolved.cache_id(), "ops@prod via alice@b1:2299 via jump2@b2");
    }

    #[test]
    fn nested_proxy_jump_expands_and_guards_loops_and_excess_hops() {
        let nested_cfg = r#"
Host prod
    HostName 10.0.0.5
    User ops
    ProxyJump inner

Host inner
    HostName 10.0.0.2
    ProxyJump outer

Host outer
    HostName 10.0.0.1
"#;
        let target = resolve_ssh_target_with(&tunnel("prod"), Some(nested_cfg)).expect("nested proxy jump");
        let addrs: Vec<&str> = target.jumps.iter().map(|j| j.addr.as_str()).collect();
        assert_eq!(addrs, vec!["outer", "inner"]);

        // Direct self-loop (`a -> a`) and circular loop (`a -> b -> a`) fail cleanly.
        let self_loop = "Host a\n  ProxyJump a\n";
        assert!(resolve_ssh_target_with(&tunnel("a"), Some(self_loop)).is_err());

        let cycle = "Host a\n  ProxyJump b\nHost b\n  ProxyJump a\n";
        assert!(resolve_ssh_target_with(&tunnel("a"), Some(cycle)).is_err());

        // > 4 hops via form or ssh config is rejected.
        let mut five_form = tunnel("prod");
        five_form.ssh_jump = Some("j1,j2,j3,j4,j5".into());
        assert!(resolve_ssh_target_with(&five_form, None).is_err());

        let five_cfg = "Host prod\n  ProxyJump j1,j2,j3,j4,j5\n";
        assert!(resolve_ssh_target_with(&tunnel("prod"), Some(five_cfg)).is_err());

        let nested_five_cfg = "Host prod\n  ProxyJump j2,j3,j4,j5\nHost j2\n  ProxyJump j1\n";
        assert!(resolve_ssh_target_with(&tunnel("prod"), Some(nested_five_cfg)).is_err());
    }
}
