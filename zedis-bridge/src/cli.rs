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

//! CLI subcommands (`setup-token`, `import-local`) and `--help` output.

use crate::accounts::{MAX_SIGNUPS, SETUP_TOKEN_ENV, SIGNUP_ENV, Setup, USERS_ENV, USERS_FILE_ENV};
use crate::{
    BASE_PATH_ENV, DEFAULT_LISTEN, audit, auth, flag, import, master_key, mcp, oidc, open_stores, prom_metrics,
    redis_store, siem, sql, store_url, webhook,
};
use zedis_connection::{disable_keychain, install_crypto_provider};
use zedis_core::fs::get_or_create_config_dir;

/// `zedis-bridge import-local`: a local directory's stores, copied once
/// into an empty database (ADR 18).
pub(crate) async fn import_local_command() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::args().any(|a| a == "--help" || a == "-h") {
        println!(
            "zedis-bridge import-local --store <url> [--from <dir>] [--audit-file <file>] \
             [--master-key-file <path> | --master-key-command <cmd>]"
        );
        println!();
        println!("Copies what a bridge keeps in its data directory (--from, else ZEDIS_CONFIG_DIR)");
        println!("— accounts, invitations, waiting requests, logins, the server list, scripts, the page's");
        println!("data, the recycle bin, the metrics history and a waiting setup token — into the empty");
        println!(
            "database --store ({}) names. It runs with that directory's master.key (or an",
            sql::STORE_ENV
        );
        println!("explicit --master-key-file / --master-key-command / ZEDIS_BRIDGE_MASTER_KEY* source):");
        println!("give every bridge on the database the same key afterwards. A database that");
        println!("already holds accounts, server entries or scripts is refused. --audit-file copies");
        println!("the lines of the file --audit-log wrote, too.");
        return Ok(());
    }
    // The directory's master key opens its secrets and seals the database's
    // check, so the directory is the configuration directory for this run.
    if let Some(from) = flag("--from") {
        zedis_core::fs::override_config_dir(std::path::PathBuf::from(from));
    }
    install_crypto_provider();
    disable_keychain();
    let external_key = master_key::install_from_args(std::env::args().skip(2)).await?;
    let from = get_or_create_config_dir()?;
    let url = store_url().ok_or_else(|| format!("import-local needs --store <url> or {}", sql::STORE_ENV))?;
    let audit_file = flag("--audit-file").map(std::path::PathBuf::from);
    let done = if redis_store::is_redis_url(&url) {
        let store = redis_store::RedisStore::connect(&url).await?;
        import::import_local(&from, audit_file.as_deref(), &store).await?
    } else {
        let store = sql::SqlStore::connect(&url).await?;
        import::import_local(&from, audit_file.as_deref(), &store).await?
    };
    println!("Copied {} into {}:", from.display(), sql::redacted(&url));
    println!("{done}");
    println!();
    if let Some(source) = external_key {
        println!(
            "Every bridge on this database must use the same {} master key.",
            source.label()
        );
    } else {
        println!(
            "Every bridge on this database now uses {}: give each the same file.",
            from.join("master.key").display()
        );
    }
    Ok(())
}

/// `zedis-bridge setup-token`: a fresh setup token, for when every
/// administrator is lost (ADR 17). Written beside the bridge's data, where
/// the running bridge reads it at the next attempt, and printed once. Host
/// access is administrator access; nothing over HTTP can do this.
pub(crate) async fn setup_token_command() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::args().any(|a| a == "--help" || a == "-h") {
        println!(
            "zedis-bridge setup-token [--store <url>] \
             [--master-key-file <path> | --master-key-command <cmd>]"
        );
        println!();
        println!("Writes a one-time setup token to setup-token in the bridge's data directory");
        println!(
            "(ZEDIS_CONFIG_DIR) — or, with --store ({}), to the database the bridges",
            sql::STORE_ENV
        );
        println!("share — and prints it. On the bridge's page, Create the administrator with it:");
        println!("a new account, or an existing one by its password, becomes an administrator.");
        println!("The token is deleted once used.");
        return Ok(());
    }
    install_crypto_provider();
    disable_keychain();
    let _ = master_key::install_from_args(std::env::args().skip(2)).await?;
    let (stores, _) = open_stores(
        store_url().as_deref(),
        &get_or_create_config_dir()?,
        audit::RETENTION_DAYS,
    )
    .await?;
    let setup = Setup::new(stores.setup);
    let token = setup.mint().await?;
    println!("Setup token — shown once, also in {}:", setup.location());
    println!();
    println!("  {token}");
    println!();
    println!("Open the bridge's page and choose Create the administrator.");
    Ok(())
}

/// `--help`.
pub(crate) fn print_help() {
    println!(
        "zedis-bridge [--listen {DEFAULT_LISTEN}] [--base-path /prefix] [--static <dir>] \
         [--insecure-cookie] [--store <url>] [--master-key-file <path> | --master-key-command <cmd>] \
         [--audit-log <file>] [--audit-writes] \
         [--audit-webhook <url> [--audit-webhook-format <name>] [--audit-webhook-events <list>]] \
         [--audit-syslog <udp://host:port|tcp://host:port>] \
         [--trusted-header <name> --trusted-proxy <cidr,…>] [--signup approval] \
         [--oidc-issuer <url> --oidc-client-id <id> --oidc-redirect-url <url>] \
         [--metrics-token <token> | --metrics-public]"
    );
    println!();
    println!("POST /v1/mcp is a Model Context Protocol server for an AI assistant (Claude");
    println!("Code, Cursor, …): a read-only account's token (issued on its account page,");
    println!("sent as `Authorization: Bearer …`) or HTTP Basic, and tools that list the");
    println!("servers, scan keys, describe one key, read INFO and SLOWLOG and run any other");
    println!("read-only command. A full account is refused there, every call is one audit");
    println!(
        "line, and an account may make {} calls a minute.",
        mcp::CALLS_PER_MINUTE
    );
    println!();
    println!("Serves the Zedis web build compiled into this binary, and forwards its RESP");
    println!("frames to the Redis servers in redis-servers.toml. --static <dir> serves that");
    println!("directory as the page instead.");
    println!("--base-path /zedis (or {BASE_PATH_ENV}) mounts the page and the API under that");
    println!("path, for a host name shared with other applications; the reverse proxy then");
    println!("forwards /zedis/ with the prefix kept.");
    println!("Accounts are registered, never configured. The first is the administrator: while");
    println!("there is none, the bridge prints a setup token in its log and writes it to");
    println!("setup-token in its data directory ({SETUP_TOKEN_ENV} chooses one in advance),");
    println!("and the page offers Create the administrator. After that an administrator");
    println!("invites each account — a role (administrator, full or read-only), the servers it");
    println!("sees, an expiry — and sends the link. `zedis-bridge setup-token` writes a new");
    println!("setup token when every administrator is lost. A deployment that still sets");
    println!("{USERS_ENV} or --users-file ({USERS_FILE_ENV}) has those accounts imported once,");
    println!("into an empty store, as full or read-only — never as administrator.");
    println!("--signup approval ({SIGNUP_ENV}) also lets anyone ask for an account from the sign-in");
    println!("page: a request signs nobody in until an administrator approves it, with a role and");
    println!("server rules, on the account page — or rejects it. Off unless set; a request waits a");
    println!(
        "week, at most {} wait at once, and every request is an audit line.",
        MAX_SIGNUPS
    );
    println!("The page asks for the username and password, scripts send HTTP Basic. A server");
    println!("entry is private to the account that added it unless it is marked shared.");
    println!("Secrets are encrypted with the master key: by default the master.key file in the");
    println!("config directory, never the OS keychain. Supply an external key via");
    println!(
        "--master-key-file <path> ({}), --master-key-command <cmd> ({}),",
        master_key::MASTER_KEY_FILE_ENV,
        master_key::MASTER_KEY_COMMAND_ENV
    );
    println!(
        "or {} (32-byte Base64 or 64-char hex; fails closed without falling back).",
        master_key::MASTER_KEY_ENV
    );
    println!("--master-key-file and --master-key-command also apply to subcommands.");
    println!(
        "--store <url> ({}, preferred: the URL carries a password) keeps the accounts, logins,",
        sql::STORE_ENV
    );
    println!("server list, recycle bin, metrics and the page's data in PostgreSQL 14+, MySQL");
    println!("8.0.19+ or Redis/Valkey (postgres://…, mysql://…, or redis://…[?prefix=zedis])");
    println!("instead of that directory, so several bridges can share them: route each browser");
    println!("to one of them by its login cookie, and give every bridge the same master.key.");
    println!(
        "--audit-log <file> ({}) appends one JSON line per login and failed",
        audit::LOG_ENV
    );
    println!("login, refusal, server entry added / edited / deleted, command that administers");
    println!("the server (CONFIG SET, ACL SETUSER, REPLICAOF, FLUSHDB, …) and command someone");
    println!(
        "had to confirm. --audit-writes ({}) adds plain data writes; reads",
        audit::WRITES_ENV
    );
    println!("are never logged. Passwords in arguments are blanked.");
    println!("Each persisted line carries a tamper-evident SHA-256 chain (seq/prev_hash/hash);");
    println!("use `zedis-bridge verify-audit` to verify a log file or shared store.");
    println!(
        "--audit-webhook <url> ({}) pushes those lines to a chat or SIEM:",
        webhook::URL_ENV
    );
    println!("a Feishu / Lark, DingTalk, WeCom or Slack bot (told apart by its host, or named");
    println!(
        "with --audit-webhook-format json|feishu|dingtalk|wecom|slack|splunk|otlp, {}),",
        webhook::FORMAT_ENV
    );
    println!("or any other URL, which gets them as JSON. Every few seconds, one message; a");
    println!(
        "signing secret / Splunk HEC or OTLP bearer token goes in {} (Feishu,",
        webhook::SECRET_ENV
    );
    println!("DingTalk, Splunk, OTLP). By default all but sign-ins,");
    println!(
        "sign-outs and MCP calls; --audit-webhook-events ({}) takes a list of",
        webhook::EVENTS_ENV
    );
    println!(
        "{}, or all. Plain data writes are never pushed.",
        webhook::EVENTS.join(", ")
    );
    println!(
        "--audit-syslog <udp://host:port|tcp://host:port> ({}) streams every",
        siem::SYSLOG_ENV
    );
    println!("recorded audit event as RFC 5424 Syslog frames without blocking requests.");
    println!(
        "--trusted-header Remote-User ({}) believes the identity a reverse proxy",
        auth::TRUSTED_HEADER_ENV
    );
    println!("(oauth2-proxy, Authelia, …) writes into that header — only on connections from");
    println!(
        "--trusted-proxy 10.0.0.0/8,… ({}); both or neither. The name must be an",
        auth::TRUSTED_PROXY_ENV
    );
    println!("account here; an invitation marked for the proxy registers that name, with no");
    println!("password. An account's server rules — \"prod-*:ro\", \"staging\", \"id:…\" — are");
    println!("the shared entries it sees (by name glob or id) and where it is read-only");
    println!("(\":ro\"; where rules disagree, write wins); none is every shared entry. Its own");
    println!("entries an account always sees and writes.");
    println!("GET /v1/metrics exports Prometheus text metrics (0.0.4): authorized for an");
    println!(
        "administrator, with `Authorization: Bearer …` matching --metrics-token ({}),",
        prom_metrics::TOKEN_ENV
    );
    println!(
        "or unauthenticated when --metrics-public ({}=1 / true) is set.",
        prom_metrics::PUBLIC_ENV
    );
    println!(
        "Native OIDC login: --oidc-issuer ({}), --oidc-client-id ({}),",
        oidc::ISSUER_ENV,
        oidc::CLIENT_ID_ENV
    );
    println!(
        "--oidc-client-secret ({}), --oidc-redirect-url ({}),",
        oidc::CLIENT_SECRET_ENV,
        oidc::REDIRECT_URL_ENV
    );
    println!(
        "--oidc-label ({}, default {:?}), --oidc-scopes ({}, default {:?}),",
        oidc::LABEL_ENV,
        oidc::DEFAULT_LABEL,
        oidc::SCOPES_ENV,
        oidc::DEFAULT_SCOPES
    );
    println!(
        "--oidc-username-claim ({}, default {:?}), --oidc-groups-claim ({}, default {:?}),",
        oidc::USERNAME_CLAIM_ENV,
        oidc::DEFAULT_USERNAME_CLAIM,
        oidc::GROUPS_CLAIM_ENV,
        oidc::DEFAULT_GROUPS_CLAIM
    );
    println!(
        "--oidc-jit ({}), --oidc-default-role ({}, default {:?}), --oidc-role-map ({}).",
        oidc::JIT_ENV,
        oidc::DEFAULT_ROLE_ENV,
        oidc::DEFAULT_ROLE_STR,
        oidc::ROLE_MAP_ENV
    );
    print_subcommands_help();
}

fn print_subcommands_help() {
    println!();
    println!("Subcommands:");
    println!("  migrate [--store <url>] [--dry-run] [--check]");
    println!("      Inspect or apply shared-store schema migrations and verify DB/Redis floors.");
    println!("  backup --output <path> [--store <url>] [--no-audit]");
    println!("      Export a consistent gzip archive (never embeds master.key).");
    println!("  restore --input <path> [--store <url>] [--force]");
    println!("      Verify SHA-256 + master.key and restore a backup archive.");
    println!(
        "  rotate-key [--old-key-file <path> | --old-key-command <cmd>] \
         [--new-key-file <path> | --new-key-command <cmd> | --generate] [--store <url>] [--dry-run]"
    );
    println!("      Verify and rotate master-key encryption for servers, live trash, and stores.");
    println!("  setup-token [--store <url>]");
    println!("      Mint a one-time setup token to create or recover an administrator.");
    println!("  import-local --store <url> [--from <dir>] [--audit-file <file>]");
    println!("      Copy a local data directory once into an empty shared database.");
    println!("  verify-audit [--file <path> | --store <url>]");
    println!("      Stream an audit log file or store and verify its SHA-256 hash chain.");
}
