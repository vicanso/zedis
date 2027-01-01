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

//! `zedis-bridge migrate [--store <url>] [--dry-run] [--check]`:
//! preflight inspection and schema migration for shared SQL (`PostgreSQL` 14+,
//! `MySQL` 8.0.19+) and `Redis` / `Valkey` (`6.2+` / `8.0+`) stores.

use crate::master_key::{self, ExternalKeyFlags};
use crate::redis_store::{RedisStore, is_redis_url};
use crate::sql::{AppliedMigrationRow, Dialect, MASTER_KEY_CHECK_TEXT, STORE_ENV, SqlStore, redacted};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::PathBuf;
use zedis_connection::string::decrypt;
use zedis_connection::{disable_keychain, has_explicit_master_key, install_crypto_provider};
use zedis_core::features::ServerFlavor;
use zedis_core::fs::{config_dir_override, get_or_create_config_dir};

const POSTGRES_FLOOR: DbVersion = DbVersion::new(14, 0, 0);
const MYSQL_FLOOR: DbVersion = DbVersion::new(8, 0, 19);
const REDIS_FLOOR: DbVersion = DbVersion::new(6, 2, 0);
const VALKEY_FLOOR: DbVersion = DbVersion::new(8, 0, 0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MigrateMode {
    Apply,
    DryRun,
    Check,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MigrateOptions {
    pub store_url: String,
    pub mode: MigrateMode,
    pub master_key: ExternalKeyFlags,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MigrateAction {
    Help,
    Run(MigrateOptions),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct DbVersion {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl DbVersion {
    pub(crate) const fn new(major: u64, minor: u64, patch: u64) -> Self {
        Self { major, minor, patch }
    }
}

impl fmt::Display for DbVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VersionCheck {
    pub raw: String,
    pub parsed: Option<DbVersion>,
    pub floor: DbVersion,
    pub supported: bool,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExpectedMigration {
    pub version: i64,
    pub description: String,
    pub checksum: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MigrationStatusKind {
    AppliedClean,
    Dirty,
    ChecksumMismatch,
    Pending,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ClassifiedMigration {
    pub version: i64,
    pub description: String,
    pub status: MigrationStatusKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MissingMigration {
    pub version: i64,
    pub description: String,
    pub success: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MigrationPlan {
    pub migrations_table_exists: bool,
    pub steps: Vec<ClassifiedMigration>,
    pub missing_from_binary: Vec<MissingMigration>,
}

impl MigrationPlan {
    pub(crate) fn applied_clean_count(&self) -> usize {
        self.steps
            .iter()
            .filter(|s| s.status == MigrationStatusKind::AppliedClean)
            .count()
    }

    pub(crate) fn dirty_steps(&self) -> Vec<&ClassifiedMigration> {
        self.steps
            .iter()
            .filter(|s| s.status == MigrationStatusKind::Dirty)
            .collect()
    }

    pub(crate) fn mismatched_steps(&self) -> Vec<&ClassifiedMigration> {
        self.steps
            .iter()
            .filter(|s| s.status == MigrationStatusKind::ChecksumMismatch)
            .collect()
    }

    pub(crate) fn pending_steps(&self) -> Vec<&ClassifiedMigration> {
        self.steps
            .iter()
            .filter(|s| s.status == MigrationStatusKind::Pending)
            .collect()
    }

    pub(crate) fn is_up_to_date(&self) -> bool {
        self.migrations_table_exists
            && self.dirty_steps().is_empty()
            && self.mismatched_steps().is_empty()
            && self.pending_steps().is_empty()
            && self.missing_from_binary.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MasterKeyStatus {
    Unsealed,
    Valid,
    Invalid(String),
}

impl MasterKeyStatus {
    fn summary_label(&self) -> String {
        match self {
            Self::Unsealed => "unsealed (master_key_check not yet written)".to_string(),
            Self::Valid => "valid (decrypts master_key_check)".to_string(),
            Self::Invalid(reason) => format!("INVALID ({reason})"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SqlInspection {
    pub redacted_url: String,
    pub dialect: Dialect,
    pub version: VersionCheck,
    pub plan: MigrationPlan,
    pub master_key: MasterKeyStatus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RedisInspection {
    pub redacted_url: String,
    pub prefix: String,
    pub ping_ok: bool,
    pub flavor: ServerFlavor,
    pub version: VersionCheck,
    pub master_key: MasterKeyStatus,
}

/// Entry point for `zedis-bridge migrate`.
pub async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let env_store = std::env::var(STORE_ENV).ok();
    let action = parse_migrate_args(std::env::args().skip(2), env_store.as_deref()).map_err(std::io::Error::other)?;
    let options = match action {
        MigrateAction::Help => {
            print_help();
            return Ok(());
        }
        MigrateAction::Run(options) => options,
    };

    install_crypto_provider();
    disable_keychain();
    let _ = master_key::install_from_flags(options.master_key.clone()).await?;

    if is_redis_url(&options.store_url) {
        run_redis_migrate(&options).await
    } else {
        run_sql_migrate(&options).await
    }
}

fn print_help() {
    println!(
        "zedis-bridge migrate [--store <url>] [--dry-run] [--check] \
         [--master-key-file <path> | --master-key-command <cmd>]"
    );
    println!();
    println!("Inspects and applies shared-store schema migrations before starting bridge");
    println!("processes. Reads --store <url>, else {STORE_ENV}. Local directory mode");
    println!("uses no SQL or Redis schema and needs no migration.");
    println!();
    println!("Modes:");
    println!("  (default)  Verify DB version floor and master.key seal, apply pending SQL");
    println!("             migrations (recovering unfinished dirty steps), and ensure");
    println!("             master_key_check is sealed.");
    println!("  --dry-run  Zero writes: print server version, floor check, master.key seal,");
    println!("             and migration classification (applied/dirty/mismatched/pending)");
    println!("             and exit 0.");
    println!("  --check    Zero writes: preflight gate for initContainers/CI. Exits 0 only");
    println!("             when version meets floor, schema is initialized with 0 dirty,");
    println!("             0 checksum mismatches, 0 pending steps, and master.key is valid.");
}

pub(crate) fn parse_migrate_args<I>(args: I, env_store: Option<&str>) -> Result<MigrateAction, String>
where
    I: IntoIterator<Item = String>,
{
    let mut iter = args.into_iter();
    let mut store_flag: Option<String> = None;
    let mut dry_run = false;
    let mut check = false;
    let mut master_key = ExternalKeyFlags::default();

    while let Some(arg) = iter.next() {
        if arg == "--help" || arg == "-h" {
            return Ok(MigrateAction::Help);
        }
        if master_key.try_take(&arg, &mut iter)? {
            continue;
        }
        if arg == "--dry-run" {
            dry_run = true;
        } else if arg == "--check" {
            check = true;
        } else if arg == "--store" {
            let value = iter
                .next()
                .ok_or_else(|| "--store requires a database or Redis URL".to_string())?;
            let trimmed = value.trim();
            if trimmed.is_empty() {
                return Err("--store requires a non-empty URL".to_string());
            }
            store_flag = Some(trimmed.to_string());
        } else if let Some(value) = arg.strip_prefix("--store=") {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                return Err("--store requires a non-empty URL".to_string());
            }
            store_flag = Some(trimmed.to_string());
        } else {
            return Err(format!("unknown argument for migrate: {arg}"));
        }
    }

    if dry_run && check {
        return Err("--dry-run and --check cannot be used together".to_string());
    }

    let store_url = store_flag
        .or_else(|| env_store.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string))
        .ok_or_else(|| {
            format!(
                "migrate needs --store <url> or {STORE_ENV} \
                 (local directory mode stores no SQL or Redis schema and needs no migration)"
            )
        })?;

    let mode = if dry_run {
        MigrateMode::DryRun
    } else if check {
        MigrateMode::Check
    } else {
        MigrateMode::Apply
    };

    Ok(MigrateAction::Run(MigrateOptions {
        store_url,
        mode,
        master_key,
    }))
}

fn take_u64_prefix(input: &str) -> Option<(u64, &str)> {
    let digits_len = input.bytes().take_while(u8::is_ascii_digit).count();
    if digits_len == 0 {
        return None;
    }
    let num = input[..digits_len].parse::<u64>().ok()?;
    Some((num, &input[digits_len..]))
}

pub(crate) fn parse_db_version(raw: &str) -> Option<DbVersion> {
    let trimmed = raw.trim();
    let rest = trimmed
        .strip_prefix("PostgreSQL")
        .or_else(|| trimmed.strip_prefix("postgresql"))
        .map(str::trim_start)
        .unwrap_or(trimmed);
    let (major, rest) = take_u64_prefix(rest)?;
    let (minor, rest) = match rest.strip_prefix('.') {
        Some(after_dot) => take_u64_prefix(after_dot).unwrap_or((0, rest)),
        None => (0, rest),
    };
    let patch = match rest.strip_prefix('.') {
        Some(after_dot) => take_u64_prefix(after_dot).map_or(0, |(v, _)| v),
        None => 0,
    };
    Some(DbVersion::new(major, minor, patch))
}

pub(crate) fn check_sql_version(dialect: Dialect, raw: &str) -> VersionCheck {
    let trimmed = raw.trim().to_string();
    let floor = match dialect {
        Dialect::Postgres => POSTGRES_FLOOR,
        Dialect::MySql => MYSQL_FLOOR,
    };
    if dialect == Dialect::MySql && trimmed.to_ascii_lowercase().contains("mariadb") {
        return VersionCheck {
            raw: trimmed,
            parsed: None,
            floor,
            supported: false,
            detail: Some("MariaDB is not supported; MySQL 8.0.19+ is required".to_string()),
        };
    }
    let parsed = parse_db_version(&trimmed);
    let supported = parsed.is_some_and(|v| v >= floor);
    let detail = match parsed {
        Some(v) if !supported => Some(format!(
            "{} server version {v} is below minimum required >= {floor}",
            dialect.label()
        )),
        None => Some(format!(
            "could not parse {} server version from '{trimmed}' (requires >= {floor})",
            dialect.label()
        )),
        Some(_) => None,
    };
    VersionCheck {
        raw: trimmed,
        parsed,
        floor,
        supported,
        detail,
    }
}

fn parse_info_fields(info: &str) -> Vec<(&str, &str)> {
    info.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(|line| line.split_once(':'))
        .map(|(k, v)| (k.trim(), v.trim()))
        .collect()
}

pub(crate) fn check_redis_info(info: &str) -> (ServerFlavor, VersionCheck) {
    let fields = parse_info_fields(info);
    let flavor = ServerFlavor::from_info(fields.iter().copied());
    let raw = match flavor {
        ServerFlavor::Redis => fields
            .iter()
            .find(|(k, _)| *k == "redis_version")
            .map(|(_, v)| (*v).to_string())
            .unwrap_or_default(),
        _ => flavor
            .own_version(fields.iter().copied())
            .or_else(|| {
                fields
                    .iter()
                    .find(|(k, _)| *k == "redis_version")
                    .map(|(_, v)| (*v).to_string())
            })
            .unwrap_or_default(),
    };

    let (floor, flavor_ok) = match flavor {
        ServerFlavor::Redis => (REDIS_FLOOR, true),
        ServerFlavor::Valkey => (VALKEY_FLOOR, true),
        _ => (REDIS_FLOOR, false),
    };

    if !flavor_ok {
        let parsed = parse_db_version(&raw);
        let detail = format!(
            "{} ({}) is not a supported bridge store; Redis >= {REDIS_FLOOR} or Valkey >= {VALKEY_FLOOR} is required",
            flavor.label(),
            if raw.is_empty() { "unknown version" } else { &raw }
        );
        return (
            flavor,
            VersionCheck {
                raw,
                parsed,
                floor,
                supported: false,
                detail: Some(detail),
            },
        );
    }

    let parsed = parse_db_version(&raw);
    let supported = parsed.is_some_and(|v| v >= floor);
    let detail = match parsed {
        Some(v) if !supported => Some(format!(
            "{} server version {v} is below minimum required >= {floor}",
            flavor.label()
        )),
        None => Some(format!(
            "could not parse {} server version from '{raw}' (requires >= {floor})",
            flavor.label()
        )),
        Some(_) => None,
    };
    (
        flavor,
        VersionCheck {
            raw,
            parsed,
            floor,
            supported,
            detail,
        },
    )
}

pub(crate) fn classify_migrations(
    migrations_table_exists: bool,
    expected: &[ExpectedMigration],
    applied: &[AppliedMigrationRow],
) -> MigrationPlan {
    let applied_map: HashMap<i64, &AppliedMigrationRow> = applied.iter().map(|row| (row.version, row)).collect();
    let mut expected_versions = HashSet::with_capacity(expected.len());
    let mut steps = Vec::with_capacity(expected.len());

    for exp in expected {
        expected_versions.insert(exp.version);
        let status = match applied_map.get(&exp.version) {
            None => MigrationStatusKind::Pending,
            Some(row) if !row.success => MigrationStatusKind::Dirty,
            Some(row) if row.checksum != exp.checksum => MigrationStatusKind::ChecksumMismatch,
            Some(_) => MigrationStatusKind::AppliedClean,
        };
        steps.push(ClassifiedMigration {
            version: exp.version,
            description: exp.description.clone(),
            status,
        });
    }

    let mut missing_from_binary: Vec<MissingMigration> = applied
        .iter()
        .filter(|row| !expected_versions.contains(&row.version))
        .map(|row| MissingMigration {
            version: row.version,
            description: row.description.clone(),
            success: row.success,
        })
        .collect();
    missing_from_binary.sort_by_key(|m| m.version);

    MigrationPlan {
        migrations_table_exists,
        steps,
        missing_from_binary,
    }
}

fn expected_migrations(dialect: Dialect) -> Vec<ExpectedMigration> {
    SqlStore::migrator(dialect)
        .iter()
        .filter(|m| !m.migration_type.is_down_migration())
        .map(|m| ExpectedMigration {
            version: m.version,
            description: m.description.to_string(),
            checksum: m.checksum.to_vec(),
        })
        .collect()
}

fn local_master_key_path() -> std::io::Result<PathBuf> {
    if let Some(dir) = config_dir_override() {
        return Ok(dir.join("master.key"));
    }
    Ok(get_or_create_config_dir()?.join("master.key"))
}

fn inspect_master_key(stored: Option<&str>) -> MasterKeyStatus {
    let key_exists = has_explicit_master_key() || local_master_key_path().is_ok_and(|path| path.exists());
    inspect_master_key_with(stored, key_exists, |cipher| decrypt(cipher).map_err(|e| e.to_string()))
}

pub(crate) fn inspect_master_key_with<F>(stored: Option<&str>, key_exists: bool, decrypt_fn: F) -> MasterKeyStatus
where
    F: FnOnce(&str) -> Result<String, String>,
{
    let Some(cipher) = stored else {
        return MasterKeyStatus::Unsealed;
    };
    if !key_exists {
        return MasterKeyStatus::Invalid(
            "store already contains master_key_check, but master.key was not found in the config directory".to_string(),
        );
    }
    match decrypt_fn(cipher) {
        Ok(text) if text == MASTER_KEY_CHECK_TEXT => MasterKeyStatus::Valid,
        _ => MasterKeyStatus::Invalid(
            "this bridge's master.key does not decrypt master_key_check: mount the same master.key used by other bridges"
                .to_string(),
        ),
    }
}

async fn inspect_sql(store: &SqlStore, url: &str) -> Result<SqlInspection, Box<dyn std::error::Error>> {
    let dialect = store.dialect();
    let raw_version = store.server_version().await?;
    let version = check_sql_version(dialect, &raw_version);
    let applied = store.list_applied_migrations().await?;
    let migrations_table_exists = applied.is_some();
    let expected = expected_migrations(dialect);
    let plan = classify_migrations(migrations_table_exists, &expected, &applied.unwrap_or_default());
    let stored_meta = store.read_master_key_check().await?;
    let master_key = inspect_master_key(stored_meta.as_deref());

    Ok(SqlInspection {
        redacted_url: redacted(url),
        dialect,
        version,
        plan,
        master_key,
    })
}

pub(crate) fn format_sql_report(info: &SqlInspection) -> String {
    let mut lines = Vec::new();
    let floor_tag = if info.version.supported { "ok" } else { "UNSUPPORTED" };
    lines.push(format!("Store:      {} ({})", info.redacted_url, info.dialect.label()));
    lines.push(format!(
        "Version:    {} (required >= {}) [{floor_tag}]",
        info.version.raw, info.version.floor
    ));
    if let Some(detail) = &info.version.detail {
        lines.push(format!("            {detail}"));
    }
    lines.push(format!("Master key: {}", info.master_key.summary_label()));
    let table_note = if info.plan.migrations_table_exists {
        ""
    } else {
        " (_sqlx_migrations missing)"
    };
    lines.push(format!(
        "Migrations: {} expected, {} applied, {} dirty, {} mismatched, {} pending{table_note}",
        info.plan.steps.len(),
        info.plan.applied_clean_count(),
        info.plan.dirty_steps().len(),
        info.plan.mismatched_steps().len(),
        info.plan.pending_steps().len(),
    ));
    for step in &info.plan.steps {
        let tag = match step.status {
            MigrationStatusKind::AppliedClean => "applied",
            MigrationStatusKind::Dirty => "dirty",
            MigrationStatusKind::ChecksumMismatch => "mismatch",
            MigrationStatusKind::Pending => "pending",
        };
        lines.push(format!("  [{tag:<8}] {:04}  {}", step.version, step.description));
    }
    for extra in &info.plan.missing_from_binary {
        let state = if extra.success { "applied" } else { "dirty" };
        lines.push(format!(
            "  [unknown ] {:04}  {} ({state}, missing in this bridge binary)",
            extra.version, extra.description
        ));
    }
    lines.join("\n")
}

fn format_version_list<I>(steps: I) -> String
where
    I: IntoIterator<Item = i64>,
{
    steps
        .into_iter()
        .map(|v| format!("{v:04}"))
        .collect::<Vec<_>>()
        .join(", ")
}

pub(crate) fn evaluate_sql_check(info: &SqlInspection) -> Result<(), String> {
    let mut reasons = Vec::new();
    if !info.version.supported {
        reasons.push(
            info.version
                .detail
                .clone()
                .unwrap_or_else(|| "database version does not meet minimum requirement".to_string()),
        );
    }
    if !info.plan.migrations_table_exists {
        reasons.push("schema is uninitialized (_sqlx_migrations table does not exist)".to_string());
    }
    let dirty = info.plan.dirty_steps();
    if !dirty.is_empty() {
        reasons.push(format!(
            "{} dirty migration(s): {}",
            dirty.len(),
            format_version_list(dirty.iter().map(|s| s.version))
        ));
    }
    let mismatched = info.plan.mismatched_steps();
    if !mismatched.is_empty() {
        reasons.push(format!(
            "{} migration checksum mismatch(es): {}",
            mismatched.len(),
            format_version_list(mismatched.iter().map(|s| s.version))
        ));
    }
    if !info.plan.missing_from_binary.is_empty() {
        reasons.push(format!(
            "{} applied migration(s) in database are missing from this bridge binary: {}",
            info.plan.missing_from_binary.len(),
            format_version_list(info.plan.missing_from_binary.iter().map(|s| s.version))
        ));
    }
    let pending = info.plan.pending_steps();
    if !pending.is_empty() {
        reasons.push(format!(
            "{} pending migration(s): {}",
            pending.len(),
            format_version_list(pending.iter().map(|s| s.version))
        ));
    }
    if let MasterKeyStatus::Invalid(reason) = &info.master_key {
        reasons.push(format!("master.key check failed: {reason}"));
    }

    if reasons.is_empty() {
        Ok(())
    } else {
        Err(format!("preflight check failed: {}", reasons.join("; ")))
    }
}

pub(crate) fn evaluate_sql_apply_preflight(info: &SqlInspection) -> Result<(), String> {
    let mut reasons = Vec::new();
    if !info.version.supported {
        reasons.push(
            info.version
                .detail
                .clone()
                .unwrap_or_else(|| "database version does not meet minimum requirement".to_string()),
        );
    }
    let mismatched = info.plan.mismatched_steps();
    if !mismatched.is_empty() {
        reasons.push(format!(
            "refusing to migrate due to checksum mismatch on migration(s): {}",
            format_version_list(mismatched.iter().map(|s| s.version))
        ));
    }
    if !info.plan.missing_from_binary.is_empty() {
        reasons.push(format!(
            "database has applied migration(s) newer than this bridge binary ({}); upgrade zedis-bridge",
            format_version_list(info.plan.missing_from_binary.iter().map(|s| s.version))
        ));
    }
    if let MasterKeyStatus::Invalid(reason) = &info.master_key {
        reasons.push(format!("master.key check failed before migration: {reason}"));
    }

    if reasons.is_empty() {
        Ok(())
    } else {
        Err(reasons.join("; "))
    }
}

async fn run_sql_migrate(options: &MigrateOptions) -> Result<(), Box<dyn std::error::Error>> {
    let store = SqlStore::connect_without_migrate(&options.store_url).await?;
    let info = inspect_sql(&store, &options.store_url).await?;

    match options.mode {
        MigrateMode::DryRun => {
            println!("{}", format_sql_report(&info));
            println!("Dry-run complete: no changes were written.");
            Ok(())
        }
        MigrateMode::Check => {
            println!("{}", format_sql_report(&info));
            evaluate_sql_check(&info).map_err(std::io::Error::other)?;
            println!("Check passed: database version, schema migrations, and master key are ready.");
            Ok(())
        }
        MigrateMode::Apply => {
            evaluate_sql_apply_preflight(&info).map_err(std::io::Error::other)?;
            let dirty_count = info.plan.dirty_steps().len();
            let pending_count = info.plan.pending_steps().len();
            let was_unsealed = info.master_key == MasterKeyStatus::Unsealed;

            if !info.plan.is_up_to_date() {
                store.apply_migrations().await?;
            }
            store.ensure_master_key_sealed().await?;

            println!(
                "Store:      {} ({}, version {})",
                info.redacted_url,
                info.dialect.label(),
                info.version.raw
            );
            if info.plan.is_up_to_date() {
                println!(
                    "Migrations: already up to date ({} applied)",
                    info.plan.applied_clean_count()
                );
            } else {
                println!(
                    "Migrations: applied {} pending, recovered {} dirty ({} total)",
                    pending_count,
                    dirty_count,
                    info.plan.steps.len()
                );
            }
            println!(
                "Master key: {}",
                if was_unsealed {
                    "sealed in store_meta.master_key_check"
                } else {
                    "verified against store_meta.master_key_check"
                }
            );
            Ok(())
        }
    }
}

async fn inspect_redis(store: &RedisStore, url: &str) -> Result<RedisInspection, Box<dyn std::error::Error>> {
    let ping_reply = store.ping().await?;
    let ping_ok = ping_reply.eq_ignore_ascii_case("PONG");
    let (flavor, version) = match store.server_info().await {
        Ok(info) => check_redis_info(&info),
        Err(e) => (
            ServerFlavor::Redis,
            VersionCheck {
                raw: "unknown".to_string(),
                parsed: None,
                floor: REDIS_FLOOR,
                supported: false,
                detail: Some(format!("INFO server failed: {e}")),
            },
        ),
    };
    let stored_meta = store.read_master_key_check().await?;
    let master_key = inspect_master_key(stored_meta.as_deref());

    Ok(RedisInspection {
        redacted_url: redacted(url),
        prefix: store.prefix().to_string(),
        ping_ok,
        flavor,
        version,
        master_key,
    })
}

pub(crate) fn format_redis_report(info: &RedisInspection) -> String {
    let floor_tag = if info.version.supported { "ok" } else { "UNSUPPORTED" };
    let ping_tag = if info.ping_ok { "PONG" } else { "FAILED" };
    let mut lines = vec![
        format!(
            "Store:      {} ({}, prefix: {})",
            info.redacted_url,
            info.flavor.label(),
            info.prefix
        ),
        format!("Ping:       {ping_tag}"),
        format!(
            "Version:    {} (required >= {}) [{floor_tag}]",
            if info.version.raw.is_empty() {
                "unknown"
            } else {
                &info.version.raw
            },
            info.version.floor
        ),
    ];
    if let Some(detail) = &info.version.detail {
        lines.push(format!("            {detail}"));
    }
    lines.push(format!("Master key: {}", info.master_key.summary_label()));
    lines.join("\n")
}

pub(crate) fn evaluate_redis_check(info: &RedisInspection) -> Result<(), String> {
    let mut reasons = Vec::new();
    if !info.ping_ok {
        reasons.push("Redis/Valkey PING did not answer PONG".to_string());
    }
    if !info.version.supported {
        reasons.push(
            info.version
                .detail
                .clone()
                .unwrap_or_else(|| "Redis/Valkey version does not meet minimum requirement".to_string()),
        );
    }
    if let MasterKeyStatus::Invalid(reason) = &info.master_key {
        reasons.push(format!("master.key check failed: {reason}"));
    }

    if reasons.is_empty() {
        Ok(())
    } else {
        Err(format!("preflight check failed: {}", reasons.join("; ")))
    }
}

async fn run_redis_migrate(options: &MigrateOptions) -> Result<(), Box<dyn std::error::Error>> {
    let store = RedisStore::connect_without_init(&options.store_url).await?;
    let info = inspect_redis(&store, &options.store_url).await?;

    match options.mode {
        MigrateMode::DryRun => {
            println!("{}", format_redis_report(&info));
            println!("Dry-run complete: no changes were written.");
            Ok(())
        }
        MigrateMode::Check => {
            println!("{}", format_redis_report(&info));
            evaluate_redis_check(&info).map_err(std::io::Error::other)?;
            println!("Check passed: Redis/Valkey store connectivity, version floor, and master key are ready.");
            Ok(())
        }
        MigrateMode::Apply => {
            evaluate_redis_check(&info).map_err(std::io::Error::other)?;
            let was_unsealed = info.master_key == MasterKeyStatus::Unsealed;
            store.ensure_master_key_sealed().await?;
            println!(
                "Store:      {} ({}, version {}, prefix: {})",
                info.redacted_url,
                info.flavor.label(),
                info.version.raw,
                info.prefix
            );
            println!(
                "Master key: {}",
                if was_unsealed {
                    format!("sealed in {}:meta", info.prefix)
                } else {
                    format!("verified against {}:meta", info.prefix)
                }
            );
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expected(version: i64, description: &str, checksum: &[u8]) -> ExpectedMigration {
        ExpectedMigration {
            version,
            description: description.to_string(),
            checksum: checksum.to_vec(),
        }
    }

    fn applied(version: i64, description: &str, success: bool, checksum: &[u8]) -> AppliedMigrationRow {
        AppliedMigrationRow {
            version,
            description: description.to_string(),
            success,
            checksum: checksum.to_vec(),
        }
    }

    #[test]
    fn cli_parses_flags_env_fallback_and_errors() {
        let args = |items: &[&str]| items.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();

        assert_eq!(parse_migrate_args(args(&["--help"]), None), Ok(MigrateAction::Help));
        assert_eq!(
            parse_migrate_args(args(&["-h", "--check"]), None),
            Ok(MigrateAction::Help)
        );

        assert_eq!(
            parse_migrate_args(
                args(&["--store", "postgres://db/zedis", "--dry-run", "--master-key-file", "/k"]),
                None
            ),
            Ok(MigrateAction::Run(MigrateOptions {
                store_url: "postgres://db/zedis".to_string(),
                mode: MigrateMode::DryRun,
                master_key: ExternalKeyFlags {
                    file: Some("/k".to_string()),
                    command: None,
                },
            }))
        );
        assert_eq!(
            parse_migrate_args(args(&["--store=mysql://db/zedis", "--check"]), None),
            Ok(MigrateAction::Run(MigrateOptions {
                store_url: "mysql://db/zedis".to_string(),
                mode: MigrateMode::Check,
                master_key: ExternalKeyFlags::default(),
            }))
        );
        assert_eq!(
            parse_migrate_args(args(&[]), Some("  redis://127.0.0.1:6379  ")),
            Ok(MigrateAction::Run(MigrateOptions {
                store_url: "redis://127.0.0.1:6379".to_string(),
                mode: MigrateMode::Apply,
                master_key: ExternalKeyFlags::default(),
            }))
        );

        // Errors: missing store, empty --store, conflicting modes, unknown flag.
        let missing = parse_migrate_args(args(&[]), Some("   ")).expect_err("missing store");
        assert!(missing.contains("local directory mode"), "{missing}");
        assert!(parse_migrate_args(args(&["--store"]), None).is_err());
        assert!(parse_migrate_args(args(&["--store="]), None).is_err());
        assert!(parse_migrate_args(args(&["--dry-run", "--check"]), Some("postgres://db/z")).is_err());
        assert!(parse_migrate_args(args(&["--unknown"]), Some("postgres://db/z")).is_err());
    }

    #[test]
    fn parses_db_versions_across_flavors() {
        assert_eq!(parse_db_version("14.0"), Some(DbVersion::new(14, 0, 0)));
        assert_eq!(
            parse_db_version("16.4 (Debian 16.4-1.pgdg120+1)"),
            Some(DbVersion::new(16, 4, 0))
        );
        assert_eq!(
            parse_db_version("PostgreSQL 15.2 on x86_64-pc-linux-gnu"),
            Some(DbVersion::new(15, 2, 0))
        );
        assert_eq!(parse_db_version("18beta1"), Some(DbVersion::new(18, 0, 0)));
        assert_eq!(parse_db_version("9.6.24"), Some(DbVersion::new(9, 6, 24)));
        assert_eq!(
            parse_db_version("8.0.19-0ubuntu0.24.04.1"),
            Some(DbVersion::new(8, 0, 19))
        );
        assert_eq!(parse_db_version("6.2"), Some(DbVersion::new(6, 2, 0)));
        assert_eq!(parse_db_version("8.0.0-rc1"), Some(DbVersion::new(8, 0, 0)));
        assert_eq!(parse_db_version(""), None);
        assert_eq!(parse_db_version("unknown"), None);
    }

    #[test]
    fn sql_version_floors_enforce_postgres_mysql_and_reject_mariadb() {
        assert!(check_sql_version(Dialect::Postgres, "14.0").supported);
        assert!(check_sql_version(Dialect::Postgres, "16.4 (Debian 16.4-1)").supported);
        assert!(!check_sql_version(Dialect::Postgres, "13.16").supported);
        assert!(!check_sql_version(Dialect::Postgres, "9.6.24").supported);

        assert!(check_sql_version(Dialect::MySql, "8.0.19").supported);
        assert!(check_sql_version(Dialect::MySql, "8.4.3").supported);
        assert!(!check_sql_version(Dialect::MySql, "8.0.18").supported);
        assert!(!check_sql_version(Dialect::MySql, "5.7.44").supported);

        let mariadb = check_sql_version(Dialect::MySql, "11.4.2-MariaDB-ubu2404");
        assert!(!mariadb.supported);
        assert!(
            mariadb.detail.as_deref().is_some_and(|d| d.contains("MariaDB")),
            "{mariadb:?}"
        );
    }

    #[test]
    fn redis_and_valkey_floors_and_unsupported_flavors() {
        let (flavor, check) = check_redis_info("# Server\r\nredis_version:6.2.0\r\n");
        assert_eq!(flavor, ServerFlavor::Redis);
        assert!(check.supported);

        let (flavor, check) = check_redis_info("# Server\r\nredis_version:6.0.20\r\n");
        assert_eq!(flavor, ServerFlavor::Redis);
        assert!(!check.supported);

        // Valkey 7.2.x advertises redis_version:7.2.4 AND valkey_version:7.2.5;
        // floor must test Valkey's own >= 8.0.0 version, not redis_version.
        let (flavor, check) = check_redis_info("# Server\r\nredis_version:7.2.4\r\nvalkey_version:7.2.5\r\n");
        assert_eq!(flavor, ServerFlavor::Valkey);
        assert!(!check.supported);

        let (flavor, check) = check_redis_info("# Server\r\nredis_version:7.2.4\r\nvalkey_version:8.0.0\r\n");
        assert_eq!(flavor, ServerFlavor::Valkey);
        assert!(check.supported);

        let (flavor, check) = check_redis_info("# Server\r\nredis_version:7.4.0\r\ndragonfly_version:df-v1.21.1\r\n");
        assert_eq!(flavor, ServerFlavor::Dragonfly);
        assert!(!check.supported);
    }

    #[test]
    fn classifies_applied_dirty_mismatched_pending_and_unknown_migrations() {
        let exp = vec![
            expected(1, "stores", b"cs1"),
            expected(2, "audit", b"cs2"),
            expected(3, "signups", b"cs3"),
        ];

        // Uninitialized DB (no _sqlx_migrations table): all pending.
        let fresh = classify_migrations(false, &exp, &[]);
        assert!(!fresh.migrations_table_exists);
        assert!(!fresh.is_up_to_date());
        assert_eq!(fresh.pending_steps().len(), 3);

        // Mixed state: 1 clean, 2 dirty, 3 pending.
        let mixed = classify_migrations(
            true,
            &exp,
            &[applied(1, "stores", true, b"cs1"), applied(2, "audit", false, b"cs2")],
        );
        assert_eq!(mixed.applied_clean_count(), 1);
        assert_eq!(mixed.dirty_steps().len(), 1);
        assert_eq!(mixed.dirty_steps()[0].version, 2);
        assert_eq!(mixed.pending_steps().len(), 1);
        assert_eq!(mixed.pending_steps()[0].version, 3);
        assert!(mixed.mismatched_steps().is_empty());

        // Checksum mismatch + unknown newer migration.
        let bad = classify_migrations(
            true,
            &exp,
            &[
                applied(1, "stores", true, b"cs1"),
                applied(2, "audit", true, b"TAMPERED"),
                applied(3, "signups", true, b"cs3"),
                applied(4, "future", true, b"cs4"),
            ],
        );
        assert_eq!(bad.applied_clean_count(), 2);
        assert_eq!(bad.mismatched_steps().len(), 1);
        assert_eq!(bad.mismatched_steps()[0].version, 2);
        assert_eq!(bad.missing_from_binary.len(), 1);
        assert_eq!(bad.missing_from_binary[0].version, 4);

        // All applied & clean.
        let clean = classify_migrations(
            true,
            &exp,
            &[
                applied(1, "stores", true, b"cs1"),
                applied(2, "audit", true, b"cs2"),
                applied(3, "signups", true, b"cs3"),
            ],
        );
        assert!(clean.is_up_to_date());
    }

    #[test]
    fn check_and_apply_preflight_enforce_safety_invariants() {
        let base_plan = MigrationPlan {
            migrations_table_exists: true,
            steps: vec![
                ClassifiedMigration {
                    version: 1,
                    description: "stores".to_string(),
                    status: MigrationStatusKind::AppliedClean,
                },
                ClassifiedMigration {
                    version: 2,
                    description: "audit".to_string(),
                    status: MigrationStatusKind::AppliedClean,
                },
            ],
            missing_from_binary: Vec::new(),
        };
        let ok_info = SqlInspection {
            redacted_url: "postgres://db:5432/zedis".to_string(),
            dialect: Dialect::Postgres,
            version: check_sql_version(Dialect::Postgres, "16.4"),
            plan: base_plan.clone(),
            master_key: MasterKeyStatus::Valid,
        };
        assert!(evaluate_sql_check(&ok_info).is_ok());
        assert!(evaluate_sql_apply_preflight(&ok_info).is_ok());

        // Uninitialized DB fails --check, passes apply preflight.
        let mut uninitialized = ok_info.clone();
        uninitialized.plan.migrations_table_exists = false;
        uninitialized.plan.steps[0].status = MigrationStatusKind::Pending;
        uninitialized.master_key = MasterKeyStatus::Unsealed;
        let check_err = evaluate_sql_check(&uninitialized).expect_err("uninitialized must fail --check");
        assert!(check_err.contains("uninitialized"), "{check_err}");
        assert!(check_err.contains("pending"), "{check_err}");
        assert!(evaluate_sql_apply_preflight(&uninitialized).is_ok());

        // Dirty step fails --check, passes apply preflight (recoverable).
        let mut dirty = ok_info.clone();
        dirty.plan.steps[1].status = MigrationStatusKind::Dirty;
        let dirty_err = evaluate_sql_check(&dirty).expect_err("dirty must fail --check");
        assert!(dirty_err.contains("dirty"), "{dirty_err}");
        assert!(evaluate_sql_apply_preflight(&dirty).is_ok());

        // Checksum mismatch and wrong master.key fail BOTH --check and apply preflight.
        let mut mismatched = ok_info.clone();
        mismatched.plan.steps[1].status = MigrationStatusKind::ChecksumMismatch;
        assert!(evaluate_sql_check(&mismatched).is_err());
        assert!(evaluate_sql_apply_preflight(&mismatched).is_err());

        let mut wrong_key = ok_info.clone();
        wrong_key.master_key = MasterKeyStatus::Invalid("wrong key".to_string());
        assert!(evaluate_sql_check(&wrong_key).is_err());
        assert!(evaluate_sql_apply_preflight(&wrong_key).is_err());

        // Verify report formatting contains expected fields.
        let report = format_sql_report(&mismatched);
        assert!(report.contains("PostgreSQL"));
        assert!(report.contains("16.4"));
        assert!(report.contains("[mismatch]"));
    }

    #[test]
    fn master_key_check_distinguishes_unsealed_missing_valid_and_invalid() {
        assert_eq!(
            inspect_master_key_with(None, false, |_| unreachable!()),
            MasterKeyStatus::Unsealed
        );
        assert!(matches!(
            inspect_master_key_with(Some("cipher"), false, |_| unreachable!()),
            MasterKeyStatus::Invalid(_)
        ));
        assert_eq!(
            inspect_master_key_with(Some("cipher"), true, |_| Ok(MASTER_KEY_CHECK_TEXT.to_string())),
            MasterKeyStatus::Valid
        );
        assert!(matches!(
            inspect_master_key_with(Some("cipher"), true, |_| Err("bad tag".to_string())),
            MasterKeyStatus::Invalid(_)
        ));
    }

    #[test]
    fn embedded_migrators_for_postgres_and_mysql_have_matching_versions() {
        let pg: Vec<i64> = expected_migrations(Dialect::Postgres)
            .into_iter()
            .map(|m| m.version)
            .collect();
        let my: Vec<i64> = expected_migrations(Dialect::MySql)
            .into_iter()
            .map(|m| m.version)
            .collect();
        assert_eq!(pg, my);
        assert!(!pg.is_empty());
    }
}
