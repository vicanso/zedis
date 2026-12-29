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

//! Redis / Valkey connection-string scheme detection and URL parsing.

use percent_encoding::percent_decode_str;
use url::Url;
use zedis_core::string::strip_ipv6_brackets;

/// The connection-string schemes Zedis reads, and whether each means TLS.
/// `valkey://` / `valkeys://` are Valkey's spelling of the same format — what
/// `valkey-cli -u` takes and what Aiven's console hands out — so a pasted
/// Valkey URI reads exactly like its `redis(s)://` twin. What Zedis *writes*
/// (`get_connection_url`) stays `redis(s)://`: that string only goes to
/// redis-rs, never to a person.
const URI_SCHEMES: [(&str, bool); 4] = [("redis", false), ("rediss", true), ("valkey", false), ("valkeys", true)];

/// `Some(tls)` for a connection-string scheme, `None` for any other.
/// Case-insensitive, as URI schemes are.
pub(super) fn scheme_tls(scheme: &str) -> Option<bool> {
    URI_SCHEMES
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(scheme))
        .map(|(_, tls)| *tls)
}

/// `true` when `input` is a connection string — `redis://`, `rediss://`,
/// `valkey://` or `valkeys://` — which is how the import dialog and the
/// command line tell a link from everything else they are handed.
pub fn is_connection_uri(input: &str) -> bool {
    input
        .trim()
        .split_once("://")
        .is_some_and(|(scheme, _)| scheme_tls(scheme).is_some())
}

#[derive(Debug, Clone, Default)]
pub(super) struct RedisUrl {
    pub(super) host: String,
    pub(super) port: Option<u16>,
    pub(super) username: String,
    pub(super) password: Option<String>,
    pub(super) tls: bool,
}

pub(super) fn parse_url(host: String) -> RedisUrl {
    // A Unix socket path is the host as it is (`is_unix_socket`); parsed as
    // `redis:///var/run/redis.sock` it had no host and the path was lost.
    if host.starts_with('/') {
        return RedisUrl {
            host,
            ..Default::default()
        };
    }
    let input_to_parse = if host.contains("://") {
        host.to_string()
    } else {
        format!("redis://{host}")
    };
    if let Ok(u) = Url::parse(input_to_parse.as_str()) {
        // Userinfo arrives percent-encoded (`p%40ss` for `p@ss`); stored as
        // it came, the password was encoded a second time when the URL was
        // built again and the server saw `p%40ss`. The import path already
        // decodes the same way.
        let decode = |s: &str| percent_decode_str(s).decode_utf8_lossy().into_owned();
        let username = decode(u.username());
        let password = u.password().map(decode);
        // `redis+unix:///path` / `unix:///path`: the socket is the path.
        if u.scheme().eq_ignore_ascii_case("unix") || u.scheme().eq_ignore_ascii_case("redis+unix") {
            return RedisUrl {
                host: u.path().to_string(),
                username,
                password,
                ..Default::default()
            };
        }
        // `url` keeps the brackets on an IPv6 host; the stored host is the
        // bare literal, bracketed again only where a URL is built.
        let host = strip_ipv6_brackets(u.host_str().unwrap_or(""));
        let port = u.port();
        RedisUrl {
            host: host.to_string(),
            port,
            username,
            password,
            tls: scheme_tls(u.scheme()).unwrap_or(false),
        }
    } else {
        RedisUrl {
            host: host.to_string(),
            ..Default::default()
        }
    }
}
