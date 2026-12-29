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

use super::form::{write_lock_from_form_value, writes_from_form_value};
use super::store::{redact_servers, server_sort_key};
use super::*;

mod host_field_tests {
    use super::parse_url;

    #[test]
    fn a_pasted_url_gives_its_credentials_decoded() {
        let url = parse_url("redis://app:p%40ss%3Aw0rd@10.0.0.5:6380".to_string());
        assert_eq!((url.host.as_str(), url.port), ("10.0.0.5", Some(6380)));
        assert_eq!(url.username, "app");
        assert_eq!(url.password.as_deref(), Some("p@ss:w0rd"));
    }

    #[test]
    fn a_socket_path_stays_the_host() {
        assert_eq!(parse_url("/var/run/redis.sock".to_string()).host, "/var/run/redis.sock");
        let url = parse_url("redis+unix:///tmp/redis.sock".to_string());
        assert_eq!(url.host, "/tmp/redis.sock");
        assert_eq!(parse_url("unix:///tmp/r.sock".to_string()).host, "/tmp/r.sock");
    }
}

#[cfg(not(target_family = "wasm"))]
mod secret_tests {
    use super::*;
    use crate::config::store::map_secrets;

    #[test]
    fn every_secret_field_is_encrypted_at_rest() {
        let mut server = RedisServer::default();
        for name in RedisServer::SECRET_FIELDS {
            *server.secret_mut(name).expect("a secret field") = Some(format!("plain-{name}"));
        }
        map_secrets(&mut server, |value| Ok(format!("enc({value})"))).expect("map");
        for name in RedisServer::SECRET_FIELDS {
            let stored = server.secret_mut(name).expect("a secret field").clone();
            assert_eq!(
                stored,
                Some(format!("enc(plain-{name})")),
                "{name} must not be written in the clear"
            );
        }
        // An unset secret stays unset.
        let mut bare = RedisServer::default();
        map_secrets(&mut bare, |value| Ok(format!("enc({value})"))).expect("map");
        assert!(bare.client_key.is_none());
    }
}

/// Real `redis-servers.toml` files from earlier releases: every entry must
/// keep parsing (an upgrade that loses connections is the worst regression
/// this file can have) and every field that still exists must survive.
mod upgrade_fixtures {
    use super::*;
    use crate::config::store::RedisServers;

    const V0_4_0: &str = include_str!("../fixtures/redis-servers-v0.4.0.toml");
    const V0_7_0: &str = include_str!("../fixtures/redis-servers-v0.7.0.toml");

    fn load(fixture: &str) -> Vec<RedisServer> {
        toml::from_str::<RedisServers>(fixture)
            .expect("an old redis-servers.toml must keep parsing")
            .servers
    }

    #[test]
    fn a_minimal_entry_parses() {
        // The contract behind `#[serde(default)]`: only id / name / host /
        // port have ever been written unconditionally.
        let servers = load("[[servers]]\nid = \"a\"\nname = \"a\"\nhost = \"h\"\nport = 1\n");
        assert_eq!(servers.len(), 1);
        assert_eq!(servers[0].port, 1);
        assert!(servers[0].password.is_none());
    }

    #[test]
    fn v0_4_0_entries_survive() {
        let servers = load(V0_4_0);
        assert_eq!(servers.len(), 2);
        let prod = &servers[0];
        assert_eq!(prod.name, "prod-cache");
        assert_eq!(prod.username.as_deref(), Some("admin"));
        assert_eq!(prod.password.as_deref(), Some("supersecret"));
        assert_eq!(prod.tls, Some(true));
        assert!(
            prod.root_cert
                .as_deref()
                .is_some_and(|c| c.starts_with("-----BEGIN CERTIFICATE-----"))
        );
        assert_eq!(prod.ssh_tunnel, Some(true));
        assert_eq!(prod.ssh_addr.as_deref(), Some("bastion.example.com:22"));
        assert_eq!(prod.readonly, Some(true));
        assert_eq!(prod.tag.as_deref(), Some("PROD"));
        assert_eq!(prod.group.as_deref(), Some("Team A"));
        assert_eq!(prod.sort_order, Some(1));
        // Fields added after 0.4 default cleanly.
        assert!(prod.ssh_key_passphrase.is_none());
        assert!(prod.default_db.is_none());
        assert!(prod.databases.is_none());
        assert_eq!(servers[1].id, "srv-2");
        assert!(servers[1].tls.is_none());
    }

    #[test]
    fn v0_7_0_entries_survive() {
        let servers = load(V0_7_0);
        assert_eq!(servers.len(), 1);
        let s = &servers[0];
        assert_eq!(s.server_type, Some(SERVER_TYPE_SENTINEL));
        assert_eq!(s.master_name.as_deref(), Some("mymaster"));
        assert_eq!(s.databases, Some(16));
        assert_eq!(s.connection_timeout, Some(5));
        assert_eq!(s.key_separator.as_deref(), Some("/"));
        assert_eq!(s.key_scan_count, Some(2000));
        assert_eq!(s.ssh_key_passphrase.as_deref(), Some("pass"));
        assert!(s.default_db.is_none());
    }

    #[test]
    fn old_files_round_trip_through_the_current_writer() {
        for fixture in [V0_4_0, V0_7_0] {
            let servers = load(fixture);
            let written = toml::to_string(&RedisServers {
                servers: servers.clone(),
            })
            .expect("serialize");
            let again = load(&written);
            assert_eq!(again, servers);
        }
    }
}

/// What `import-local` reads: no file and an empty one are no entries,
/// a damaged one is an error, and a file's entries come back as written.
#[test]
fn a_server_file_is_read_without_touching_the_list() {
    let dir = std::env::temp_dir().join(format!("zedis-read-servers-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    let path = dir.join("redis-servers.toml");
    assert!(read_servers_file(&path).expect("no file").is_empty());
    std::fs::write(&path, "\n").expect("write");
    assert!(read_servers_file(&path).expect("empty file").is_empty());
    std::fs::write(
        &path,
        "[[servers]]\nid = \"a\"\nname = \"one\"\nhost = \"h\"\nport = 1\n",
    )
    .expect("write");
    let servers = read_servers_file(&path).expect("file");
    assert_eq!((servers.len(), servers[0].name.as_str()), (1, "one"));
    std::fs::write(&path, "not toml [").expect("write");
    assert!(read_servers_file(&path).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn every_listed_secret_is_a_field_and_taking_them_leaves_none() {
    let mut server = RedisServer::default();
    for name in RedisServer::SECRET_FIELDS {
        let field = server
            .secret_mut(name)
            .expect("a listed secret must resolve to a field");
        *field = Some(format!("value-of-{name}"));
    }
    assert!(server.secret_mut("host").is_none(), "a setting is not a secret");
    // An empty string is what a cleared form field leaves: not "set".
    server.ssh_password = Some(String::new());

    let set = server.take_secrets();
    assert_eq!(set.len(), RedisServer::SECRET_FIELDS.len() - 1);
    assert!(!set.contains(&"ssh_password"));
    let json = serde_json::to_string(&server).expect("json");
    assert!(!json.contains("value-of-"), "no secret survives take_secrets: {json}");
}

#[test]
fn ipv6_hosts_are_bracketed_in_urls_and_stripped_on_import() {
    let mut s = RedisServer {
        host: "::1".into(),
        port: 6379,
        ..Default::default()
    };
    assert_eq!(s.get_connection_url(), "redis://[::1]:6379");
    s.password = Some("pw".into());
    assert_eq!(s.get_connection_url(), "redis://:pw@[::1]:6379");
    s.username = Some("app".into());
    assert_eq!(s.get_connection_url(), "redis://app:pw@[::1]:6379");
    s.host = "[::1]".into();
    assert_eq!(
        s.get_connection_url(),
        "redis://app:pw@[::1]:6379",
        "an already bracketed host is not wrapped twice"
    );
    // Names and IPv4 are untouched.
    s.host = "redis.example.com".into();
    assert_eq!(s.get_connection_url(), "redis://app:pw@redis.example.com:6379");

    // A pasted URI keeps the bare literal; the brackets come back only
    // where a URL is built.
    let imported = RedisServer::from_import_uri("redis://[2001:db8::1]:6380/2").expect("uri");
    assert_eq!(imported.host, "2001:db8::1");
    assert_eq!(imported.port, 6380);
    assert_eq!(imported.default_db, Some(2));
    assert_eq!(imported.get_connection_url(), "redis://[2001:db8::1]:6380");
    // The form's host field takes a URL too.
    let form = parse_url("redis://[::1]:6390".to_string());
    assert_eq!(form.host, "::1");
    assert_eq!(form.port, Some(6390));
}

#[test]
fn redis_insight_sentinel_entries_keep_both_logins() {
    // Redis Insight: top-level credentials are the sentinel's, the
    // master's own sit under `sentinelMaster`.
    let ri = r#"[{
        "host": "sentinel.example.com", "port": 26379, "name": "s", "connectionType": "SENTINEL",
        "username": "sentinel-user", "password": "sentinel-pw",
        "sentinelMaster": { "name": "mymaster", "username": "app", "password": "master-pw" }
    }]"#;
    let servers = RedisServer::from_import_multi(ri).expect("ri import");
    let s = &servers[0];
    assert_eq!(s.server_type, Some(SERVER_TYPE_SENTINEL));
    assert_eq!(s.master_name.as_deref(), Some("mymaster"));
    assert_eq!(s.username.as_deref(), Some("app"));
    assert_eq!(s.password.as_deref(), Some("master-pw"));
    assert_eq!(s.sentinel_username.as_deref(), Some("sentinel-user"));
    assert_eq!(s.sentinel_password.as_deref(), Some("sentinel-pw"));
    assert!(s.has_sentinel_credentials());
    let login = s.sentinel_login();
    assert_eq!(login.username.as_deref(), Some("sentinel-user"));
    assert_eq!(login.password.as_deref(), Some("sentinel-pw"));
    assert_eq!(login.host, s.host, "only the credentials change");

    // One set of credentials stays with the data nodes, as before.
    let ri = r#"[{
        "host": "h", "port": 26379, "name": "s", "connectionType": "SENTINEL", "password": "pw",
        "sentinelMaster": { "name": "mymaster" }
    }]"#;
    let servers = RedisServer::from_import_multi(ri).expect("ri import");
    let s = &servers[0];
    assert_eq!(s.password.as_deref(), Some("pw"));
    assert!(s.sentinel_username.is_none() && s.sentinel_password.is_none());
    assert!(!s.has_sentinel_credentials());
}

#[test]
fn export_strips_the_sentinel_password_with_the_others() {
    let s = RedisServer {
        host: "h".into(),
        port: 1,
        password: Some("data-secret".into()),
        sentinel_password: Some("sentinel-secret".into()),
        ..Default::default()
    };
    let json = s.to_export_json(false).expect("json");
    assert!(!json.contains("data-secret") && !json.contains("sentinel-secret"));
    let json = s.to_export_json(true).expect("json");
    assert!(json.contains("sentinel-secret"));
    let redacted = redact_servers(vec![s]).expect("toml");
    assert!(redacted.contains("sentinel_password = \"<redacted>\""));
    assert!(!redacted.contains("sentinel-secret"));
}

fn sample_server() -> RedisServer {
    RedisServer {
        id: "src-id".into(),
        name: "prod-cache".into(),
        host: "10.0.0.5".into(),
        port: 6379,
        username: Some("admin".into()),
        password: Some("supersecret".into()),
        ssh_tunnel: Some(true),
        ssh_addr: Some("bastion:22".into()),
        ssh_username: Some("ops".into()),
        ssh_key: Some("-----BEGIN OPENSSH PRIVATE KEY-----\n...".into()),
        updated_at: Some("2026-05-14T08:00:00".into()),
        tag: Some("PROD".into()),
        tag_color: Some("magenta".into()),
        ..Default::default()
    }
}

#[test]
fn redacted_toml_keeps_identity_and_hides_every_secret() {
    let mut server = sample_server();
    server.ssh_password = Some("ssh-pw-9f1".into());
    server.ssh_key_passphrase = Some("unlock-7c2".into());
    server.client_key = Some("-----BEGIN PRIVATE KEY-----".into());
    let redacted = redact_servers(vec![server]).expect("redact");
    assert!(redacted.contains("prod-cache") && redacted.contains("10.0.0.5") && redacted.contains("bastion:22"));
    // Values, not field names: `ssh_key_passphrase` itself must stay.
    for secret in ["supersecret", "ssh-pw-9f1", "unlock-7c2", "PRIVATE KEY"] {
        assert!(!redacted.contains(secret), "{secret} leaked");
    }
    assert_eq!(redacted.matches("<redacted>").count(), 5);
    // The certificate (public) is not a secret and stays readable.
    assert!(redacted.contains("ssh_key_passphrase = \"<redacted>\""));
}

#[test]
fn export_strips_secrets_by_default() {
    let json = sample_server().to_export_json(false).expect("serialize");
    // Plain identifiers should be there.
    assert!(json.contains("\"prod-cache\""));
    assert!(json.contains("10.0.0.5"));
    // Secrets must be absent.
    assert!(!json.contains("supersecret"));
    assert!(!json.contains("PRIVATE KEY"));
    // Source id should be blanked so import allocates fresh.
    assert!(json.contains("\"id\": \"\""));
}

#[test]
fn export_with_secrets_keeps_credentials() {
    let json = sample_server().to_export_json(true).expect("serialize");
    assert!(json.contains("supersecret"));
    assert!(json.contains("PRIVATE KEY"));
}

#[test]
fn import_assigns_fresh_id() {
    let exported = sample_server().to_export_json(false).expect("serialize");
    let imported = RedisServer::from_import_json(&exported).expect("import");
    assert_ne!(imported.id, "src-id");
    assert!(!imported.id.is_empty());
    assert_eq!(imported.name, "prod-cache");
    // Stripped secrets remain None.
    assert!(imported.password.is_none());
    assert!(imported.ssh_key.is_none());
}

#[test]
fn import_rejects_missing_required_fields() {
    let bad = r#"{"id":"","name":"","host":"h","port":1}"#;
    assert!(RedisServer::from_import_json(bad).is_err());
    let bad2 = r#"{"id":"","name":"n","host":"","port":1}"#;
    assert!(RedisServer::from_import_json(bad2).is_err());
    let bad3 = r#"{"id":"","name":"n","host":"h","port":0}"#;
    assert!(RedisServer::from_import_json(bad3).is_err());
}

#[test]
fn import_rejects_malformed_json() {
    assert!(RedisServer::from_import_json("not json").is_err());
}

#[test]
fn import_uri_parses_rediss_with_credentials() {
    let s = RedisServer::from_import_uri("rediss://default:s3cr3t@unified-moccasin-144033.upstash.io:6379")
        .expect("import uri");
    assert_eq!(s.host, "unified-moccasin-144033.upstash.io");
    assert_eq!(s.port, 6379);
    assert_eq!(s.username.as_deref(), Some("default"));
    assert_eq!(s.password.as_deref(), Some("s3cr3t"));
    assert_eq!(s.tls, Some(true));
    // Name defaults to the host; id is freshly allocated.
    assert_eq!(s.name, "unified-moccasin-144033.upstash.io");
    assert!(!s.id.is_empty());
}

#[test]
fn import_uri_plain_redis_defaults_port_and_no_tls() {
    let s = RedisServer::from_import_uri("redis://cache.internal").expect("import uri");
    assert_eq!(s.host, "cache.internal");
    assert_eq!(s.port, 6379);
    assert!(s.username.is_none());
    assert!(s.password.is_none());
    assert!(s.tls.is_none());
}

#[test]
fn import_uri_percent_decodes_and_allows_password_only() {
    // Password-only (empty username) and a percent-encoded `@`.
    let s = RedisServer::from_import_uri("redis://:p%40ss@10.0.0.5:6380").expect("import uri");
    assert!(s.username.is_none());
    assert_eq!(s.password.as_deref(), Some("p@ss"));
    assert_eq!(s.port, 6380);
}

#[test]
fn import_uri_multi_host_takes_first_seed_and_ignores_query() {
    // The comma-separated multi-host + client-options form some clients
    // emit for clusters. Only the first address is kept — topology is
    // discovered at connect — and the query options are dropped.
    let s = RedisServer::from_import_uri(
        "redis://:pass@192.168.1.10:31545,192.168.1.11:31167,192.168.1.12:30105/?slow=200ms&maxProcessing=1000",
    )
    .expect("import uri");
    assert_eq!(s.host, "192.168.1.10");
    assert_eq!(s.port, 31545);
    assert!(s.username.is_none());
    assert_eq!(s.password.as_deref(), Some("pass"));
    assert!(s.tls.is_none());
}

#[test]
fn import_uri_comma_in_password_is_not_a_host_list() {
    // A raw comma is legal inside userinfo — only commas after the
    // last `@` (the host part) trigger the multi-host reduction.
    let s = RedisServer::from_import_uri("redis://user:pa,ss@10.0.0.5:6380").expect("import uri");
    assert_eq!(s.host, "10.0.0.5");
    assert_eq!(s.port, 6380);
    assert_eq!(s.password.as_deref(), Some("pa,ss"));
}

#[test]
fn import_uri_pins_the_path_database() {
    let pinned = RedisServer::from_import_uri("redis://h:6379/3").expect("uri");
    assert_eq!(pinned.default_db, Some(3));
    // DB 0 is a pin, not an absent one.
    let zero = RedisServer::from_import_uri("redis://h:6379/0").expect("uri");
    assert_eq!(zero.default_db, Some(0));
    // No path (with or without the trailing slash) leaves it unpinned.
    assert_eq!(
        RedisServer::from_import_uri("redis://h:6379").expect("uri").default_db,
        None
    );
    assert_eq!(
        RedisServer::from_import_uri("redis://h:6379/").expect("uri").default_db,
        None
    );
    // A query string is a client option, not part of the index.
    assert_eq!(
        RedisServer::from_import_uri("redis://h:6379/7?slow=1")
            .expect("uri")
            .default_db,
        Some(7)
    );
}

#[test]
fn import_uri_rejects_bad_scheme_and_missing_host() {
    assert!(RedisServer::from_import_uri("http://example.com:6379").is_err());
    assert!(RedisServer::from_import_uri("not a uri").is_err());
}

#[test]
fn import_uri_reads_valkey_schemes_like_their_redis_twins() {
    // What Aiven's console hands out and `valkey-cli -u` takes.
    let tls = RedisServer::from_import_uri("valkeys://default:s3cr3t@valkey-demo.aivencloud.com:12691/2")
        .expect("valkeys uri");
    assert_eq!(tls.host, "valkey-demo.aivencloud.com");
    assert_eq!(tls.port, 12691);
    assert_eq!(tls.username.as_deref(), Some("default"));
    assert_eq!(tls.password.as_deref(), Some("s3cr3t"));
    assert_eq!(tls.default_db, Some(2));
    assert_eq!(tls.tls, Some(true));
    // Dialed as the format redis-rs knows, whatever it was pasted as.
    assert!(tls.get_connection_url().starts_with("rediss://"));

    let plain = RedisServer::from_import_uri("valkey://h:6380").expect("valkey uri");
    assert_eq!(plain.port, 6380);
    assert!(plain.tls.is_none());

    // Schemes are case-insensitive, and the dispatch agrees with the parser.
    let shouted = RedisServer::from_import("  VALKEYS://h:6379  ").expect("uri branch");
    assert_eq!(shouted.tls, Some(true));
    // The server form's host field takes one too.
    assert!(parse_url("valkeys://h:6379".to_string()).tls);
}

#[test]
fn the_write_lock_follows_the_tag_unless_the_entry_says() {
    let mut server = RedisServer::default();
    assert!(!server.write_locked(), "an untagged entry is not locked");
    server.tag_color = Some("magenta".to_string());
    assert!(server.write_locked(), "production is, by its tag");
    server.write_lock = Some(false);
    assert!(!server.write_locked(), "unless it opts out");
    server.tag_color = None;
    server.write_lock = Some(true);
    assert!(server.write_locked(), "and any entry may opt in");
    server.readonly = Some(true);
    assert!(
        !server.write_locked(),
        "read-only is the stronger answer: nothing to unlock"
    );
    server.readonly = None;
    // The form's three answers, and what an older config or an import says.
    for (given, want) in [
        (None, None),
        (Some("0"), None),
        (Some("default"), None),
        (Some("1"), Some(true)),
        (Some("locked"), Some(true)),
        (Some("true"), Some(true)),
        (Some("2"), Some(false)),
        (Some("unlocked"), Some(false)),
        (Some("false"), Some(false)),
    ] {
        assert_eq!(write_lock_from_form_value(given), want, "{given:?}");
    }
    // The form's one choice, what it stores, and the way back.
    for (choice, want) in [
        ("0", (None, None)),
        ("1", (None, Some(false))),
        ("2", (None, Some(true))),
        ("3", (Some(true), None)),
    ] {
        assert_eq!(writes_from_form_value(choice), want, "{choice}");
        let (readonly, write_lock) = want;
        assert_eq!(
            writes_index(readonly, write_lock).to_string(),
            choice,
            "{choice} round-trips"
        );
    }
    assert_eq!(writes_from_form_value("readonly"), (Some(true), None));
    assert_eq!(writes_from_form_value("nonsense"), (None, None));
    assert_eq!(writes_index(Some(true), Some(true)), 3, "read-only wins over the lock");
    assert_eq!(writes_index(Some(false), Some(true)), 2);
}

#[test]
fn only_the_four_schemes_count_as_connection_uris() {
    for uri in ["redis://h", "rediss://h", "valkey://h", "valkeys://h", " Redis://h "] {
        assert!(is_connection_uri(uri), "{uri}");
    }
    for other in [
        "http://h",
        "redis:h",
        "h:6379",
        r#"{"host":"redis://h"}"#,
        "--port=6379",
    ] {
        assert!(!is_connection_uri(other), "{other}");
    }
}

#[test]
fn import_dispatches_uri_vs_json() {
    // Leading redis:// routes to the URI parser.
    let from_uri = RedisServer::from_import("  rediss://h:6379  ").expect("uri branch");
    assert_eq!(from_uri.host, "h");
    assert_eq!(from_uri.tls, Some(true));
    // Anything else routes to the JSON parser.
    let json = sample_server().to_export_json(false).expect("serialize");
    let from_json = RedisServer::from_import(&json).expect("json branch");
    assert_eq!(from_json.name, "prod-cache");
}

#[test]
fn import_redis_insight_standalone_sample() {
    // The exact shape Redis Insight writes for "export databases".
    let ri = r#"[
      {
        "id": "e8ee0846-71df-4f60-95dc-9fb19285d7ab",
        "host": "127.0.0.1",
        "port": 6379,
        "name": "127.0.0.1:6379",
        "db": null,
        "username": null,
        "password": null,
        "connectionType": "STANDALONE",
        "tls": null,
        "verifyServerCert": null,
        "caCert": null,
        "clientCert": null,
        "ssh": null,
        "sshOptions": null
      }
    ]"#;
    let servers = RedisServer::from_import_multi(ri).expect("ri import");
    assert_eq!(servers.len(), 1);
    let s = &servers[0];
    assert_eq!(s.host, "127.0.0.1");
    assert_eq!(s.port, 6379);
    assert_eq!(s.name, "127.0.0.1:6379");
    assert_eq!(s.server_type, Some(SERVER_TYPE_AUTO)); // STANDALONE → detect
    assert!(s.username.is_none() && s.password.is_none());
    assert!(s.tls.is_none() && s.insecure.is_none());
    assert!(s.ssh_tunnel.is_none() && s.ssh_addr.is_none());
    assert_eq!(s.default_db, None); // "db": null ⇒ unpinned
    // A fresh id is allocated, not the Redis Insight UUID.
    assert!(!s.id.is_empty());
    assert_ne!(s.id, "e8ee0846-71df-4f60-95dc-9fb19285d7ab");
}

#[test]
fn import_redis_insight_pins_selected_db() {
    let ri = r#"[
      { "host": "h", "port": 6379, "name": "n", "db": 5, "connectionType": "STANDALONE" }
    ]"#;
    let servers = RedisServer::from_import_multi(ri).expect("ri import");
    assert_eq!(servers[0].default_db, Some(5));
}

#[test]
fn import_redis_insight_maps_tls_ssh_and_cluster() {
    let ri = r#"[
      {
        "host": "redis.example.com",
        "port": 6380,
        "name": "prod",
        "username": "app",
        "password": "pw",
        "connectionType": "CLUSTER",
        "tls": true,
        "verifyServerCert": false,
        "caCert": { "name": "ca", "certificate": "-----BEGIN CERTIFICATE-----CA-----END CERTIFICATE-----" },
        "clientCert": { "name": "cli", "certificate": "-----BEGIN CERTIFICATE-----CLI-----END CERTIFICATE-----", "key": "-----BEGIN PRIVATE KEY-----K-----END PRIVATE KEY-----" },
        "ssh": true,
        "sshOptions": { "host": "bastion.example.com", "port": 2222, "username": "ops", "password": "sshpw", "privateKey": "-----BEGIN OPENSSH PRIVATE KEY-----PK", "passphrase": "keypw" }
      }
    ]"#;
    let servers = RedisServer::from_import_multi(ri).expect("ri import");
    let s = &servers[0];
    // Regression: this was `Some(1)` — the *Standalone* pin, which also
    // switches off topology detection — so every imported Redis Insight
    // cluster opened as a single node.
    assert_eq!(s.server_type, Some(SERVER_TYPE_CLUSTER));
    assert_ne!(s.server_type, Some(SERVER_TYPE_STANDALONE));
    assert_eq!(s.username.as_deref(), Some("app"));
    assert_eq!(s.password.as_deref(), Some("pw"));
    assert_eq!(s.tls, Some(true));
    assert_eq!(s.insecure, Some(true)); // verifyServerCert=false → skip verify
    assert!(s.root_cert.as_deref().expect("ca").contains("CA"));
    assert!(s.client_cert.as_deref().expect("client cert").contains("CLI"));
    assert!(s.client_key.as_deref().expect("client key").contains("PRIVATE KEY"));
    assert_eq!(s.ssh_tunnel, Some(true));
    assert_eq!(s.ssh_addr.as_deref(), Some("bastion.example.com:2222"));
    assert_eq!(s.ssh_username.as_deref(), Some("ops"));
    assert_eq!(s.ssh_password.as_deref(), Some("sshpw"));
    assert!(s.ssh_key.as_deref().expect("ssh key").contains("OPENSSH"));
    assert_eq!(s.ssh_key_passphrase.as_deref(), Some("keypw"));
}

#[test]
fn import_redis_insight_multiple_entries_get_distinct_ids() {
    let ri = r#"[
      { "host": "a", "port": 6379, "name": "A", "connectionType": "STANDALONE" },
      { "host": "b", "port": 6380, "name": "B", "connectionType": "SENTINEL" }
    ]"#;
    let servers = RedisServer::from_import_multi(ri).expect("ri import");
    assert_eq!(servers.len(), 2);
    assert_eq!(servers[0].host, "a");
    assert_eq!(servers[1].server_type, Some(SERVER_TYPE_SENTINEL));
    assert_ne!(servers[0].id, servers[1].id);
}

#[test]
fn import_multi_still_handles_zedis_json_and_uri() {
    // Non-Redis-Insight JSON (no connectionType) routes to the Zedis path.
    let json = sample_server().to_export_json(true).expect("serialize");
    let from_json = RedisServer::from_import_multi(&json).expect("zedis json");
    assert_eq!(from_json.len(), 1);
    assert_eq!(from_json[0].name, "prod-cache");
    // A bare URI still yields a single server.
    let from_uri = RedisServer::from_import_multi("redis://h:6379").expect("uri");
    assert_eq!(from_uri.len(), 1);
    assert_eq!(from_uri[0].host, "h");
}

#[test]
fn export_many_round_trips_through_import() {
    let a = sample_server();
    let mut b = sample_server();
    b.name = "second".into();
    b.host = "10.0.0.6".into();
    let json = RedisServer::to_export_json_many(&[a, b], true).expect("export many");
    assert!(json.trim_start().starts_with('['), "expected a JSON array");
    let imported = RedisServer::from_import_multi(&json).expect("import array");
    assert_eq!(imported.len(), 2);
    assert_eq!(imported[0].name, "prod-cache");
    assert_eq!(imported[1].name, "second");
    // Fresh, distinct ids — never the source id, never empty.
    assert_ne!(imported[0].id, imported[1].id);
    assert!(imported.iter().all(|s| !s.id.is_empty() && s.id != "src-id"));
}

#[test]
fn export_strips_install_local_sort_order_but_keeps_group() {
    let mut s = sample_server();
    s.group = Some("Team A".into());
    s.sort_order = Some(42);
    let json = s.to_export_json(false).expect("serialize");
    assert!(json.contains("\"Team A\""));
    // Null (None) fields are stripped from the export entirely — including
    // the blanked sort_order, which the receiver's upsert reassigns.
    assert!(!json.contains("sort_order"));
    assert!(!json.contains(": null"), "exported JSON should contain no null fields");
    let imported = RedisServer::from_import_json(&json).expect("import");
    assert_eq!(imported.group.as_deref(), Some("Team A"));
    assert!(imported.sort_order.is_none());
}

#[test]
fn server_sort_key_orders_groups_then_sort_order_then_name() {
    let mk = |group: Option<&str>, order: Option<i64>, name: &str| RedisServer {
        id: name.into(),
        name: name.into(),
        host: "h".into(),
        port: 1,
        group: group.map(String::from),
        sort_order: order,
        ..Default::default()
    };
    let mut servers = [
        mk(None, None, "zeta"),
        mk(Some("B"), Some(0), "b0"),
        mk(Some("A"), Some(1), "a1"),
        mk(Some("A"), Some(0), "a0"),
        mk(None, Some(0), "alpha-ungrouped"),
    ];
    servers.sort_by_key(server_sort_key);
    let names: Vec<&str> = servers.iter().map(|s| s.name.as_str()).collect();
    // Grouped first (alphabetical group, then sort_order), then
    // ungrouped (sort_order then name).
    assert_eq!(names, vec!["a0", "a1", "b0", "alpha-ungrouped", "zeta"]);
}

#[test]
fn key_separator_defaults_to_colon() {
    let mut s = sample_server();
    assert_eq!(s.resolve_key_separator(), ":");
    s.key_separator = Some("  ".into());
    assert_eq!(s.resolve_key_separator(), ":");
    s.key_separator = Some("_".into());
    assert_eq!(s.resolve_key_separator(), "_");
    assert_eq!(s.key_separator_override(), Some("_"));
}

/// Only the *default* is smaller on production: a count set in Settings
/// or on the entry is what the user asked for, tag or no tag.
#[test]
fn a_production_entry_scans_in_smaller_pages_by_default() {
    let mut s = sample_server();
    s.tag_color = Some("magenta".into());
    assert_eq!(s.resolve_key_scan_count(None), PRODUCTION_KEY_SCAN_COUNT);
    assert_eq!(s.resolve_key_scan_count(Some(20_000)), 20_000);
    s.key_scan_count = Some(5_000);
    assert_eq!(s.resolve_key_scan_count(None), 5_000);
    // Any other tag is not production.
    s.key_scan_count = None;
    s.tag_color = Some("teal".into());
    assert_eq!(s.resolve_key_scan_count(None), DEFAULT_KEY_SCAN_COUNT);
}

#[test]
fn a_typed_scan_count_is_clamped() {
    let mut s = sample_server();
    s.key_scan_count = Some(5);
    assert_eq!(s.resolve_key_scan_count(None), MIN_KEY_SCAN_COUNT);
    s.key_scan_count = Some(500);
    assert_eq!(s.resolve_key_scan_count(Some(2_000)), MIN_KEY_SCAN_COUNT);
    s.key_scan_count = Some(1_000_000);
    assert_eq!(s.resolve_key_scan_count(None), MAX_KEY_SCAN_COUNT);
    s.key_scan_count = None;
    assert_eq!(s.resolve_key_scan_count(Some(5)), MIN_KEY_SCAN_COUNT);
    assert_eq!(s.resolve_key_scan_count(Some(1_000_000)), MAX_KEY_SCAN_COUNT);
}

#[test]
fn key_behavior_overrides_fall_back_to_global() {
    let mut s = sample_server();
    // The sample is tagged production, so its default is that one.
    assert_eq!(s.resolve_key_scan_count(None), PRODUCTION_KEY_SCAN_COUNT);
    assert_eq!(s.resolve_key_scan_count(Some(2_000)), 2_000);
    assert_eq!(s.resolve_max_key_tree_depth(5), 5);
    assert_eq!(s.resolve_auto_expand_threshold(100), 100);
    assert!(s.resolve_show_key_tree_ttl(true));
    assert!(!s.resolve_show_key_tree_ttl(false));
    assert_eq!(s.show_key_tree_ttl_form_index(), 0);

    s.key_scan_count = Some(5_000);
    s.max_key_tree_depth = Some(3);
    s.auto_expand_threshold = Some(50);
    s.show_key_tree_ttl = Some(false);
    assert_eq!(s.resolve_key_scan_count(Some(2_000)), 5_000);
    assert_eq!(s.resolve_max_key_tree_depth(5), 3);
    assert_eq!(s.resolve_auto_expand_threshold(100), 50);
    assert!(!s.resolve_show_key_tree_ttl(true));
    assert_eq!(s.show_key_tree_ttl_form_index(), 2);
}

#[test]
fn default_db_pin_beats_the_remembered_db() {
    let mut s = sample_server();
    assert_eq!(s.resolve_default_db(7), 7);
    s.default_db = Some(3);
    assert_eq!(s.resolve_default_db(7), 3);
    // DB 0 is a pin like any other, not "unset".
    s.default_db = Some(0);
    assert_eq!(s.resolve_default_db(7), 0);
}

#[test]
fn form_data_parses_default_db() {
    let form = |value: &str| {
        let mut data = IndexMap::new();
        data.insert("name".to_string(), "srv".to_string());
        data.insert("host".to_string(), "127.0.0.1".to_string());
        data.insert("default_db".to_string(), value.to_string());
        RedisServer::from_form_data("id", &data).default_db
    };
    assert_eq!(form("4"), Some(4));
    // The `> 0` filter the other numeric overrides use would wrongly
    // drop this one — DB 0 is the most common pin of all.
    assert_eq!(form("0"), Some(0));
    assert_eq!(form("65535"), Some(65535));
    // Clearing the field unpins.
    assert_eq!(form(""), None);
    assert_eq!(form("   "), None);
    // Out of u16 range / not a number: rejected by the form's validator
    // before it gets here, and ignored if it ever does.
    assert_eq!(form("65536"), None);
    assert_eq!(form("-1"), None);
    assert_eq!(form("abc"), None);
}

/// The port written in the host is the one meant, over the Port field's
/// 6379; a host without one leaves the field to say it.
#[test]
fn form_data_takes_the_port_written_in_the_host() {
    let form = |host: &str, port: &str| {
        let mut data = IndexMap::new();
        data.insert("host".to_string(), host.to_string());
        data.insert("port".to_string(), port.to_string());
        let server = RedisServer::from_form_data("id", &data);
        (server.host, server.port)
    };
    assert_eq!(form("redis://h:6380", "6379"), ("h".to_string(), 6380));
    assert_eq!(form("h:6381", "6379"), ("h".to_string(), 6381));
    assert_eq!(form("h", "6382"), ("h".to_string(), 6382));
    assert_eq!(form("redis://h", "6383"), ("h".to_string(), 6383));
}

/// A connection string pasted into Host fills what it names and nothing
/// else; a bare `host:port` splits; a plain host is left as it is.
#[test]
fn a_pasted_host_fills_what_it_names() {
    let fields =
        |text: &str| form_fields_from_pasted_host(text).map(|fields| fields.into_iter().collect::<HashMap<_, _>>());

    let full = fields("  rediss://alice:p%40ss@cache.example.com:6380/2?protocol=resp3  ").expect("a URI");
    assert_eq!(full.get("host").map(String::as_str), Some("cache.example.com"));
    assert_eq!(full.get("name").map(String::as_str), Some("cache.example.com"));
    assert_eq!(full.get("port").map(String::as_str), Some("6380"));
    assert_eq!(full.get("username").map(String::as_str), Some("alice"));
    assert_eq!(full.get("password").map(String::as_str), Some("p@ss"));
    assert_eq!(full.get("tls").map(String::as_str), Some("true"));
    assert_eq!(full.get("default_db").map(String::as_str), Some("2"));
    assert_eq!(full.get("resp3").map(String::as_str), Some("1"));

    // What the URI does not carry is not touched; the scheme always
    // says TLS, and the port defaults as a client would.
    let bare = fields("valkey://h").expect("a URI");
    assert_eq!(bare.get("port").map(String::as_str), Some("6379"));
    assert_eq!(bare.get("tls").map(String::as_str), Some("false"));
    for absent in ["username", "password", "default_db", "resp3"] {
        assert!(!bare.contains_key(absent), "{absent} is not in the URI");
    }
    // A password alone (`:secret@`) carries no username.
    let password_only = fields("redis://:secret@h:6379").expect("a URI");
    assert_eq!(password_only.get("password").map(String::as_str), Some("secret"));
    assert!(!password_only.contains_key("username"));

    let ipv6 = fields("redis://[::1]:7000").expect("a URI");
    assert_eq!(ipv6.get("host").map(String::as_str), Some("::1"));
    assert_eq!(ipv6.get("port").map(String::as_str), Some("7000"));

    let split = fields("10.0.0.5:6380").expect("host:port");
    assert_eq!(split.get("host").map(String::as_str), Some("10.0.0.5"));
    assert_eq!(split.get("port").map(String::as_str), Some("6380"));
    assert_eq!(split.len(), 3, "host, port and name only: {split:?}");
    let split_v6 = fields("[::1]:6380").expect("bracketed host:port");
    assert_eq!(split_v6.get("host").map(String::as_str), Some("::1"));

    for plain in [
        "cache.example.com",
        "10.0.0.5",
        "::1",
        "fe80::1:6379",
        "/var/run/redis.sock",
        "h:notaport",
        "h:99999",
        ":6379",
        "user@h:6379",
        "redis://",
        "postgres://h:5432",
        "",
    ] {
        assert!(fields(plain).is_none(), "{plain:?} goes in as it is");
    }
}
