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

//! The HTTP bridge: RESP in, RESP out, over one endpoint.
//!
//! A browser cannot open a TCP socket, so the web build of Zedis sends its
//! Redis traffic here and this process does the dialling — with the same
//! `zedis-connection` code the desktop client uses, so SSH tunnels, TLS,
//! Sentinel and cluster discovery all work without being reimplemented
//! (ADR 9).
//!
//! Deliberately not a subcommand of the desktop binary: that one links a
//! window system, wgpu and the whole asset bundle, none of which belongs on
//! a server.
//!
//! One thing it does differently from the desktop on purpose: the master key
//! for the secrets in `redis-servers.toml` comes from the `master.key` file,
//! never the OS keychain (`disable_keychain`). A service has no session to
//! answer a keychain prompt in.
//!
//! Downstream extension binaries can depend on `zedis_bridge` as a library,
//! implement [`AuthProvider`], [`ApprovalHook`], and [`PolicySource`], and
//! launch via [`serve_with_extensions`] or [`run_cli_with_extensions`].

mod account_api;
mod accounts;
mod api;
mod audit;
mod auth;
mod backup;
mod cli;
mod extensions;
mod handover;
mod import;
mod key_rotation;
mod master_key;
mod mcp;
mod metrics;
mod migrate_cmd;
mod oidc;
mod page_data;
mod policy;
mod presence;
mod prom_metrics;
mod redis_store;
mod resp;
mod session;
mod siem;
mod sql;
mod static_files;
mod store;
mod totp;
mod trash;
mod watch;
mod webhook;

pub use accounts::{AccountChange, AccountError, AccountView, Accounts, Role, Signup};
pub use api::{AppState, normalize_base_path, router};
pub use audit::{Audit, CommandLine, Event, Origin, Outcome, ServerRef};
pub use auth::{CookiePolicy, Logins, Throttle, TrustedProxy};
pub use extensions::{
    ApprovalContext, ApprovalDecision, ApprovalHook, AuthProvider, BridgeExtensions, BridgePolicy,
    CommandApprovalContext, ExtensionContext, ExternalAuth, ExternalAuthOutcome, PolicySource,
};
pub use oidc::OidcSettings;
pub use presence::Presence;
pub use prom_metrics::{AuthOutcome, McpOutcome, MetricsAccess, PromMetrics, RedisCommandOutcome};
pub use store::{Servers, StoreFuture};

use accounts::{SETUP_TOKEN_ENV, SIGNUP_ENV, Setup, USERS_ENV, USERS_FILE_ENV};
use session::Sessions;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tracing_subscriber::EnvFilter;
use zedis_connection::{clear_expired_cache, disable_keychain, install_crypto_provider};
use zedis_core::fs::get_or_create_config_dir;

/// Loopback by default. Binding every interface is opting in to handing the
/// network a door into every configured Redis instance, so it has to be typed.
pub const DEFAULT_LISTEN: &str = "127.0.0.1:7379";

/// `--base-path` for a deployment that is configured by its environment.
const BASE_PATH_ENV: &str = "ZEDIS_BRIDGE_BASE_PATH";

/// Programmatic configuration for [`serve_with_extensions`].
#[derive(Clone, Debug)]
pub struct BridgeServerConfig {
    pub listen: String,
    pub base_path: String,
    pub secure_cookie: bool,
    pub web_root: Option<PathBuf>,
    pub store_url: Option<String>,
    pub trusted_header: Option<String>,
    pub trusted_proxy: Option<String>,
    pub signup: Signup,
    pub audit_log: Option<String>,
    pub audit_writes: bool,
    pub audit_retention_days: u32,
    pub audit_webhook_url: Option<String>,
    pub audit_webhook_format: Option<String>,
    pub audit_webhook_secret: Option<String>,
    pub audit_webhook_events: Option<String>,
    pub audit_syslog: Option<String>,
    pub users_file: Option<PathBuf>,
    pub data_dir: Option<PathBuf>,
    pub metrics_token: Option<String>,
    pub metrics_public: bool,
    pub oidc: OidcSettings,
}

impl Default for BridgeServerConfig {
    fn default() -> Self {
        Self {
            listen: DEFAULT_LISTEN.to_string(),
            base_path: String::new(),
            secure_cookie: true,
            web_root: None,
            store_url: None,
            trusted_header: None,
            trusted_proxy: None,
            signup: Signup::Off,
            audit_log: None,
            audit_writes: false,
            audit_retention_days: audit::RETENTION_DAYS,
            audit_webhook_url: None,
            audit_webhook_format: None,
            audit_webhook_secret: None,
            audit_webhook_events: None,
            audit_syslog: None,
            users_file: None,
            data_dir: None,
            metrics_token: None,
            metrics_public: false,
            oidc: OidcSettings::default(),
        }
    }
}

impl BridgeServerConfig {
    /// Builds server configuration from process CLI flags and environment
    /// variables, matching the `zedis-bridge` binary defaults.
    pub fn from_env_and_args() -> Result<Self, Box<dyn std::error::Error>> {
        let secure_cookie = !std::env::args().any(|a| a == "--insecure-cookie");
        let base_path = flag("--base-path")
            .or_else(|| std::env::var(BASE_PATH_ENV).ok())
            .map(|raw| api::normalize_base_path(&raw))
            .transpose()?
            .unwrap_or_default();
        let signup = Signup::from_setting(setting("--signup", SIGNUP_ENV).as_deref())?;
        let audit_retention_days = flag("--audit-retention-days")
            .or_else(|| std::env::var(audit::RETENTION_DAYS_ENV).ok())
            .map(|days| days.trim().parse::<u32>())
            .transpose()
            .map_err(|e| format!("--audit-retention-days: {e}"))?
            .unwrap_or(audit::RETENTION_DAYS);
        let audit_writes = std::env::args().any(|a| a == "--audit-writes")
            || std::env::var(audit::WRITES_ENV).is_ok_and(|v| matches!(v.trim(), "1" | "true" | "yes"));
        let audit_log = flag("--audit-log")
            .or_else(|| std::env::var(audit::LOG_ENV).ok())
            .map(|setting| setting.trim().to_string())
            .filter(|setting| !setting.is_empty());
        let metrics_public = std::env::args().any(|a| a == "--metrics-public")
            || std::env::var(prom_metrics::PUBLIC_ENV)
                .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"));
        let metrics_token = setting("--metrics-token", prom_metrics::TOKEN_ENV);

        Ok(Self {
            listen: flag("--listen").unwrap_or_else(|| DEFAULT_LISTEN.to_string()),
            base_path,
            secure_cookie,
            web_root: flag("--static").map(PathBuf::from),
            store_url: store_url(),
            trusted_header: setting("--trusted-header", auth::TRUSTED_HEADER_ENV),
            trusted_proxy: setting("--trusted-proxy", auth::TRUSTED_PROXY_ENV),
            signup,
            audit_log,
            audit_writes,
            audit_retention_days,
            audit_webhook_url: flag("--audit-webhook")
                .or_else(|| std::env::var(webhook::URL_ENV).ok())
                .filter(|url| !url.trim().is_empty()),
            audit_webhook_format: flag("--audit-webhook-format").or_else(|| std::env::var(webhook::FORMAT_ENV).ok()),
            audit_webhook_secret: flag("--audit-webhook-secret").or_else(|| std::env::var(webhook::SECRET_ENV).ok()),
            audit_webhook_events: flag("--audit-webhook-events").or_else(|| std::env::var(webhook::EVENTS_ENV).ok()),
            audit_syslog: setting("--audit-syslog", siem::SYSLOG_ENV),
            users_file: flag("--users-file")
                .or_else(|| std::env::var(USERS_FILE_ENV).ok())
                .map(PathBuf::from),
            data_dir: None,
            metrics_token,
            metrics_public,
            oidc: OidcSettings::from_env_and_args(),
        })
    }
}

pub(crate) fn flag(name: &str) -> Option<String> {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == name {
            return args.next();
        }
        if let Some(value) = arg.strip_prefix(name).and_then(|rest| rest.strip_prefix('=')) {
            return Some(value.to_string());
        }
    }
    None
}

/// A setting's flag, else its environment variable — the one a container
/// sets, since arguments there replace the image's whole command line. Blank
/// is unset.
fn setting(flag_name: &str, env_name: &str) -> Option<String> {
    flag(flag_name)
        .or_else(|| std::env::var(env_name).ok())
        .filter(|v| !v.trim().is_empty())
}

/// Where the bridge keeps what it keeps (ADR 18): the database `--store`
/// names (PostgreSQL, MySQL, or Redis/Valkey), or the local directory.
pub(crate) async fn open_stores(
    store: Option<&str>,
    data_dir: &Path,
    audit_retention_days: u32,
) -> std::io::Result<(store::Stores, &'static str)> {
    match store.filter(|url| !url.trim().is_empty()) {
        Some(url) if redis_store::is_redis_url(url) => {
            let store = redis_store::RedisStore::connect(url)
                .await?
                .with_audit_retention_days(audit_retention_days);
            let lower = url.trim_start().to_ascii_lowercase();
            let kind = if lower.starts_with("valkey://") || lower.starts_with("valkeys://") {
                "valkey"
            } else {
                "redis"
            };
            tracing::info!(
                store = sql::redacted(url),
                prefix = store.prefix(),
                "the stores are in Redis"
            );
            Ok((store.stores(), kind))
        }
        Some(url) => {
            let store = sql::SqlStore::connect(url).await?;
            let kind = match store.dialect() {
                sql::Dialect::Postgres => "postgres",
                sql::Dialect::MySql => "mysql",
            };
            tracing::info!(store = sql::redacted(url), dialect = ?store.dialect(), "the stores are in a database");
            Ok((store.stores(), kind))
        }
        None => Ok((store::Stores::local(data_dir), "local")),
    }
}

/// The database `--store` (or the environment) names, if any.
pub(crate) fn store_url() -> Option<String> {
    flag("--store")
        .or_else(|| std::env::var(sql::STORE_ENV).ok())
        .filter(|url| !url.trim().is_empty())
}

/// Standard `zedis-bridge` CLI entrypoint with default no-op extensions.
pub async fn run_cli() -> Result<(), Box<dyn std::error::Error>> {
    run_cli_with_extensions(BridgeExtensions::default()).await
}

/// Standard `zedis-bridge` CLI entrypoint with custom [`BridgeExtensions`].
pub async fn run_cli_with_extensions(extensions: BridgeExtensions) -> Result<(), Box<dyn std::error::Error>> {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")))
        .try_init();

    if std::env::args().nth(1).as_deref() == Some("setup-token") {
        return cli::setup_token_command().await;
    }
    if std::env::args().nth(1).as_deref() == Some("import-local") {
        return cli::import_local_command().await;
    }
    if std::env::args().nth(1).as_deref() == Some("migrate") {
        return migrate_cmd::run().await;
    }
    if std::env::args().nth(1).as_deref() == Some("backup") {
        return backup::run_backup().await;
    }
    if std::env::args().nth(1).as_deref() == Some("restore") {
        return backup::run_restore().await;
    }
    if std::env::args().nth(1).as_deref() == Some("rotate-key") {
        return key_rotation::run().await;
    }
    if std::env::args().nth(1).as_deref() == Some("verify-audit") {
        return audit::chain::run_cli().await;
    }

    if std::env::args().any(|a| a == "--help" || a == "-h") {
        cli::print_help();
        return Ok(());
    }

    install_crypto_provider();
    disable_keychain();
    let _ = master_key::install_from_args(std::env::args().skip(1)).await?;

    let config = BridgeServerConfig::from_env_and_args()?;
    serve_with_extensions(config, extensions).await
}

/// Starts the HTTP bridge server with the supplied [`BridgeServerConfig`] and
/// [`BridgeExtensions`].
pub async fn serve_with_extensions(
    config: BridgeServerConfig,
    extensions: BridgeExtensions,
) -> Result<(), Box<dyn std::error::Error>> {
    // Idempotent guards when a downstream binary calls `serve_with_extensions`
    // directly without going through `run_cli`.
    install_crypto_provider();
    disable_keychain();

    let base_path = api::normalize_base_path(&config.base_path)?;
    let trusted = trusted_proxy(config.trusted_header.clone(), config.trusted_proxy.clone())?;
    let oidc = oidc::OidcService::from_settings(&config.oidc)?;
    if let Some(oidc) = &oidc {
        tracing::info!(label = oidc.label(), "OIDC login enabled");
    }
    if config.signup.is_open() {
        tracing::info!("anyone may ask for an account: administrators approve or reject each on the account page");
    }

    let data_dir = match &config.data_dir {
        Some(dir) => {
            std::fs::create_dir_all(dir)?;
            dir.clone()
        }
        None => get_or_create_config_dir()?,
    };
    let (stores, store_kind) = open_stores(config.store_url.as_deref(), &data_dir, config.audit_retention_days).await?;
    let prom_metrics = PromMetrics::new(store_kind);
    let metrics_access = MetricsAccess::new(config.metrics_public, config.metrics_token.as_deref());
    let entries = stores.servers.list().await?.len();
    tracing::info!(entries, "server list loaded");
    let accounts = Accounts::load(stores.accounts.clone()).await?;
    let setup = Setup::new(stores.setup.clone());

    report_proxy(trusted.as_ref(), oidc.as_ref(), &accounts);

    let audit = open_audit(config.audit_log.as_deref(), config.audit_writes, stores.audit.clone())?;
    let audit = with_audit_webhook(audit, &config)?;
    let audit = with_audit_syslog(audit, &config)?;

    import_configured_users(&accounts, &audit, config.users_file.as_deref()).await?;
    report_accounts(&accounts, &setup).await?;

    let logins = auth::Logins::load(stores.logins.clone(), &accounts).await;
    tracing::info!(live = logins.len(), "saved logins restored");
    let throttle = match stores.peers.clone() {
        Some(peers) => auth::Throttle::shared(peers, store::process_id().to_string()),
        None => auth::Throttle::new(),
    };
    let presence = match stores.peers.clone() {
        Some(peers) => presence::Presence::shared(peers, store::process_id().to_string()),
        None => presence::Presence::new(),
    };
    if let Some(peers) = stores.peers.clone() {
        let held = store::Held {
            servers: stores.servers.clone(),
            accounts: accounts.clone(),
            logins: logins.clone(),
            throttle: throttle.clone(),
            presence: presence.clone(),
        };
        tokio::spawn(store::keep_in_step(peers, held));
    }

    let sessions = Sessions::new();
    let unlocks = policy::Unlocks::new();
    let watches = watch::Watches::new();
    tokio::spawn(
        Housekeeping {
            sessions: sessions.clone(),
            logins: logins.clone(),
            accounts: accounts.clone(),
            throttle: throttle.clone(),
            unlocks: unlocks.clone(),
            presence: presence.clone(),
            watches: watches.clone(),
            trash: stores.trash.clone(),
            metrics: stores.metrics.clone(),
            audit: audit.log().cloned(),
            audit_retention_days: config.audit_retention_days,
        }
        .run(),
    );

    let web_root = validate_web_root(config.web_root)?;

    let listener = tokio::net::TcpListener::bind(&config.listen).await?;
    tracing::info!(addr = %listener.local_addr()?, base_path = %format!("{base_path}/"), "zedis-bridge listening");

    let app = api::router(api::AppState {
        accounts,
        sessions,
        logins,
        audit,
        trusted,
        unlocks,
        cookie: auth::CookiePolicy::new(config.secure_cookie, &base_path),
        base_path,
        web_root,
        mcp_calls: mcp::Limiter::new(),
        presence,
        watches,
        servers: stores.servers,
        trash: stores.trash,
        metrics: stores.metrics,
        page_data: stores.page_data,
        throttle,
        setup,
        signup: config.signup,
        store_probe: stores.peers.clone(),
        extensions,
        prom_metrics,
        metrics_access,
        oidc,
    });
    // With the peer's address, which the audit log records beside whatever
    // a proxy wrote in `X-Forwarded-For`.
    axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await?;
    Ok(())
}

/// Identities from a reverse proxy: both settings or neither, because a
/// header without the addresses it is believed from is a header anyone
/// can write (`auth::TrustedProxy`).
fn trusted_proxy(
    header: Option<String>,
    networks: Option<String>,
) -> Result<Option<auth::TrustedProxy>, Box<dyn std::error::Error>> {
    let trusted = match (header, networks) {
        (Some(header), Some(networks)) => Some(auth::TrustedProxy::new(&header, &networks)?),
        (None, None) => None,
        (Some(_), None) => {
            return Err(
                "--trusted-header needs --trusted-proxy: without the proxy's addresses, \
                        anyone could write the header"
                    .into(),
            );
        }
        (None, Some(_)) => {
            return Err("--trusted-proxy needs --trusted-header: which header carries the identity?".into());
        }
    };
    Ok(trusted)
}

/// Whom the reverse proxy or OIDC signs in, or — with neither — the
/// accounts that cannot sign in at all.
fn report_proxy(trusted: Option<&auth::TrustedProxy>, oidc: Option<&Arc<oidc::OidcService>>, accounts: &Accounts) {
    let passwordless = accounts.passwordless();
    match (trusted, oidc) {
        (Some(proxy), _) => tracing::info!(
            header = proxy.header(),
            networks = %proxy.networks(),
            proxy_only_accounts = passwordless.len(),
            "identities from the reverse proxy are trusted"
        ),
        (None, Some(oidc)) => tracing::info!(
            label = oidc.label(),
            passwordless_accounts = passwordless.len(),
            "passwordless accounts sign in through OIDC"
        ),
        (None, None) if !passwordless.is_empty() => tracing::warn!(
            accounts = passwordless.join(", "),
            "accounts without a password cannot sign in without --trusted-header or --oidc-issuer"
        ),
        (None, None) => {}
    }
}

/// The audit log, when asked for: opened before anything can happen, and
/// a path that cannot be opened stops the bridge (ADR 11).
fn open_audit(
    audit_setting: Option<&str>,
    audit_writes: bool,
    database: Option<Arc<dyn store::AuditLog>>,
) -> Result<audit::Audit, Box<dyn std::error::Error>> {
    let audit = match (audit_setting, database) {
        (Some(audit::OFF), _) if audit_writes => return Err("--audit-writes needs an audit; --audit-log is off".into()),
        (Some(audit::OFF), _) => audit::Audit::off(),
        (Some(path), shared) => {
            let path = PathBuf::from(path);
            let audit =
                audit::Audit::open(&path, audit_writes).map_err(|e| format!("--audit-log {}: {e}", path.display()))?;
            if shared.is_some() {
                tracing::warn!(
                    path = %path.display(),
                    "the audit goes to a file instead of the database: each bridge on it keeps its own"
                );
            }
            tracing::info!(path = %path.display(), writes = audit_writes, "audit log open");
            audit
        }
        (None, Some(log)) => {
            tracing::info!(writes = audit_writes, "audit kept in the database");
            audit::Audit::to(log, audit_writes)
        }
        (None, None) if audit_writes => return Err("--audit-writes needs --audit-log".into()),
        (None, None) => audit::Audit::off(),
    };
    Ok(audit)
}

/// The webhook, when asked for, checked here too: a URL or a list that
/// is wrong stops the bridge rather than pushing nothing all day.
fn with_audit_webhook(
    audit: audit::Audit,
    config: &BridgeServerConfig,
) -> Result<audit::Audit, Box<dyn std::error::Error>> {
    let Some(url) = config
        .audit_webhook_url
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty())
    else {
        return Ok(audit);
    };
    let config = webhook::WebhookConfig::new(
        url,
        config.audit_webhook_format.as_deref(),
        config.audit_webhook_secret.clone(),
        config.audit_webhook_events.as_deref(),
    )
    .map_err(|e| format!("--audit-webhook: {e}"))?;
    tracing::info!(
        host = config.host(),
        format = config.format().name(),
        events = %config.events().join(","),
        signed = config.signed(),
        "audit webhook on"
    );
    Ok(audit.with_webhook(webhook::Webhook::start(config)))
}

fn with_audit_syslog(
    audit: audit::Audit,
    config: &BridgeServerConfig,
) -> Result<audit::Audit, Box<dyn std::error::Error>> {
    let Some(raw) = config.audit_syslog.as_deref().map(str::trim).filter(|u| !u.is_empty()) else {
        return Ok(audit);
    };
    let syslog_cfg = siem::SyslogConfig::parse(raw).map_err(|e| format!("--audit-syslog: {e}"))?;
    tracing::info!(
        transport = syslog_cfg.transport().name(),
        target = syslog_cfg.target(),
        "audit syslog on"
    );
    Ok(audit.with_syslog(siem::SyslogSink::start(syslog_cfg)))
}

/// The accounts a deployment configured before registration, imported
/// once into an empty store — after the audit is open, since each is a
/// line — and never read again.
async fn import_configured_users(
    accounts: &Accounts,
    audit: &audit::Audit,
    users_file: Option<&Path>,
) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(records) = accounts::import_records(users_file)? {
        let names: Vec<(String, &'static str)> = records.iter().map(|r| (r.name.clone(), r.role.name())).collect();
        match accounts.import(records).await? {
            0 => tracing::warn!(
                accounts = accounts.len(),
                "{USERS_ENV} / {USERS_FILE_ENV} are ignored: accounts are registered now, and the store has some"
            ),
            imported => {
                for (name, role) in &names {
                    audit.record(
                        name,
                        &audit::Origin::default(),
                        audit::Event::AccountImported {
                            target: name.clone(),
                            role,
                        },
                    );
                }
                tracing::info!(
                    imported,
                    "accounts imported from the configured users; remove that setting now"
                );
            }
        }
    }
    Ok(())
}

/// How many accounts there are, and — while none is an administrator — how
/// one is seated.
async fn report_accounts(accounts: &Accounts, setup: &Setup) -> Result<(), Box<dyn std::error::Error>> {
    tracing::info!(
        accounts = accounts.len(),
        administrators = accounts.admin_count(),
        read_only = accounts.read_only_count(),
        with_server_rules = accounts.with_server_rules(),
        mcp_tokens = accounts.mcp_token_count(),
        "accounts loaded"
    );
    if accounts.admin_count() == 0 {
        if std::env::var(SETUP_TOKEN_ENV).is_ok_and(|t| !t.trim().is_empty()) {
            tracing::warn!("no administrator yet: open the page and Create the administrator with {SETUP_TOKEN_ENV}");
        } else {
            match setup.for_start().await? {
                Some(token) => tracing::warn!(
                    kept = setup.location(),
                    "no administrator yet: open the page and Create the administrator with the setup token {token}"
                ),
                None => tracing::warn!(
                    kept = setup.location(),
                    "no administrator yet: a setup token is waiting (in the log of the bridge that kept it; \
                     `zedis-bridge setup-token` keeps a new one)"
                ),
            }
        }
    }
    Ok(())
}

/// What the minute's sweep keeps in order: each a handle onto what the
/// routes hold too.
struct Housekeeping {
    sessions: Sessions,
    logins: auth::Logins,
    accounts: Accounts,
    throttle: auth::Throttle,
    unlocks: policy::Unlocks,
    presence: presence::Presence,
    watches: watch::Watches,
    trash: trash::TrashBin,
    metrics: metrics::MetricsHistory,
    audit: Option<Arc<dyn store::AuditLog>>,
    audit_retention_days: u32,
}

impl Housekeeping {
    /// Once a minute, for the life of the process.
    async fn run(self) {
        let Self {
            sessions: sweeper,
            logins: login_sweeper,
            accounts: account_sweeper,
            throttle: throttle_sweeper,
            unlocks: unlock_sweeper,
            presence: presence_sweeper,
            watches: watch_sweeper,
            trash: trash_sweeper,
            metrics: metrics_pruner,
            audit: audit_pruner,
            audit_retention_days,
        } = self;
        let mut tick = tokio::time::interval(Duration::from_secs(60));
        loop {
            tick.tick().await;
            let expired = login_sweeper.sweep(&account_sweeper);
            login_sweeper.flush().await;
            if expired > 0 {
                tracing::info!(expired, "swept idle logins");
            }
            throttle_sweeper.sweep().await;
            match account_sweeper.purge_expired_invites().await {
                Ok(0) => {}
                Ok(purged) => tracing::info!(purged, "purged expired invitations"),
                Err(e) => tracing::warn!(error = %e, "the expired invitations could not be purged"),
            }
            match account_sweeper.purge_expired_signups().await {
                Ok(0) => {}
                Ok(purged) => tracing::info!(purged, "purged requests for an account nobody answered"),
                Err(e) => tracing::warn!(error = %e, "the unanswered requests could not be purged"),
            }
            let (gone, online) = presence_sweeper.sweep();
            for (account, kind) in gone {
                tracing::info!(account, kind, online, "client offline");
            }
            presence_sweeper.prune_shared().await;
            let ended = unlock_sweeper.sweep();
            if ended > 0 {
                tracing::info!(ended, "swept ended write windows");
            }
            match trash_sweeper.purge_expired().await {
                Ok(0) => {}
                Ok(purged) => tracing::info!(purged, "purged day-old recycle bin entries"),
                Err(e) => tracing::warn!(error = %e, "the recycle bin purge did not finish"),
            }
            if audit_retention_days > 0
                && let Some(log) = &audit_pruner
            {
                let kept_ms = i64::from(audit_retention_days) * 86_400_000;
                match log.prune(metrics::now_ms() - kept_ms).await {
                    Ok(0) => {}
                    Ok(pruned) => tracing::info!(pruned, days = audit_retention_days, "pruned old audit lines"),
                    Err(e) => tracing::warn!(error = %e, "the old audit lines could not be pruned"),
                }
            }
            if let Ok(pruned) = metrics_pruner.prune().await
                && pruned > 0
            {
                tracing::info!(pruned, "pruned week-old metrics");
            }
            let ended = watch_sweeper.sweep();
            if ended > 0 {
                tracing::info!(ended, live = watch_sweeper.len(), "swept idle and expired watches");
            }
            let dropped = sweeper.sweep().await;
            if dropped > 0 {
                let live = sweeper.len().await;
                tracing::info!(dropped, live, "swept idle sessions");
            }
            clear_expired_cache();
        }
    }
}

/// Serving the web build from here is what makes the page same-origin with
/// the API: no CORS to configure, and the login cookie can stay
/// `SameSite=Strict`.
fn validate_web_root(web_root: Option<PathBuf>) -> Result<Option<PathBuf>, Box<dyn std::error::Error>> {
    match &web_root {
        Some(root) => match root.canonicalize() {
            Ok(path) => tracing::info!(path = %path.display(), "serving the web build from a directory"),
            Err(e) => {
                tracing::error!(error = %e, path = %root.display(), "--static is not a readable directory");
                return Err(e.into());
            }
        },
        None => tracing::info!("serving the web build (compiled in; a debug build reads zedis-web/www from disk)"),
    }
    Ok(web_root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_flag_reads_both_spellings() {
        assert_eq!(DEFAULT_LISTEN, "127.0.0.1:7379");
        assert!(flag("--definitely-not-passed").is_none());
    }

    #[test]
    fn a_trusted_header_needs_the_proxies_it_is_believed_from() {
        let proxy = trusted_proxy(Some("Remote-User".to_string()), Some("10.0.0.0/8".to_string()))
            .expect("both settings")
            .expect("a proxy");
        assert_eq!(proxy.header(), "remote-user");
        assert!(trusted_proxy(None, None).expect("neither setting").is_none());

        let header_alone =
            trusted_proxy(Some("Remote-User".to_string()), None).expect_err("a header without its proxies");
        assert!(header_alone.to_string().contains("--trusted-proxy"), "{header_alone}");
        let proxies_alone = trusted_proxy(None, Some("10.0.0.0/8".to_string())).expect_err("proxies without a header");
        assert!(
            proxies_alone.to_string().contains("--trusted-header"),
            "{proxies_alone}"
        );
    }

    #[test]
    fn the_audit_goes_where_the_settings_say_and_a_wrong_one_stops_the_bridge() {
        let dir = std::env::temp_dir().join(format!("zedis-bridge-audit-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).expect("scratch directory");
        let database: Arc<dyn store::AuditLog> =
            Arc::new(audit::LocalAuditLog::open(&dir.join("database.log")).expect("a stand-in for the database"));

        assert!(open_audit(None, false, None).expect("no audit").log().is_none());
        let Err(no_log) = open_audit(None, true, None) else {
            panic!("--audit-writes without an audit started");
        };
        assert!(no_log.to_string().contains("--audit-log"), "{no_log}");

        let kept = open_audit(None, true, Some(database.clone())).expect("the database's audit");
        assert!(kept.log().is_some_and(|log| Arc::ptr_eq(log, &database)));
        assert!(kept.logs_writes());

        let off = open_audit(Some(audit::OFF), false, Some(database.clone())).expect("off");
        assert!(off.log().is_none());
        let Err(off_with_writes) = open_audit(Some(audit::OFF), true, Some(database.clone())) else {
            panic!("--audit-writes with the audit off started");
        };
        assert!(off_with_writes.to_string().contains("off"), "{off_with_writes}");

        let path = dir.join("audit.log");
        let file = open_audit(Some(&path.to_string_lossy()), false, Some(database.clone())).expect("a file");
        assert!(file.log().is_some_and(|log| !Arc::ptr_eq(log, &database)));
        assert!(!file.logs_writes());
        assert!(path.exists());

        let unopenable = path.join("audit.log");
        let Err(refused) = open_audit(Some(&unopenable.to_string_lossy()), false, None) else {
            panic!("an audit that cannot be opened started");
        };
        assert!(refused.to_string().starts_with("--audit-log "), "{refused}");

        std::fs::remove_dir_all(&dir).expect("remove the scratch directory");
    }
}
