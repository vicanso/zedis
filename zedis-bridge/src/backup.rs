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

//! `zedis-bridge backup` and `zedis-bridge restore`: consistent portable
//! gzip-compressed JSON backups with SHA-256 integrity checks and
//! `master.key` verification across local, SQL, and Redis/Valkey stores.

pub(crate) mod archive;
mod backend;
#[cfg(test)]
mod tests;

use crate::audit;
use crate::master_key::{self, ExternalKeyFlags};
use crate::redis_store::{RedisStore, is_redis_url};
use crate::sql::{MASTER_KEY_CHECK_TEXT, STORE_ENV, SqlStore};
use archive::{BackupManifest, open_archive, seal_archive, write_atomic_0600};
use backend::{BackupTarget, LocalBackupStore, display_store};
use std::fs;
use std::io;
use std::path::PathBuf;
use zedis_connection::string::{decrypt, encrypt};
use zedis_connection::{disable_keychain, has_explicit_master_key, install_crypto_provider};
use zedis_core::fs::{config_dir_override, get_or_create_config_dir};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BackupOptions {
    pub output: PathBuf,
    pub store_url: Option<String>,
    pub include_audit: bool,
    pub master_key: ExternalKeyFlags,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BackupAction {
    Help,
    Run(BackupOptions),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RestoreOptions {
    pub input: PathBuf,
    pub store_url: Option<String>,
    pub force: bool,
    pub master_key: ExternalKeyFlags,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RestoreAction {
    Help,
    Run(RestoreOptions),
}

pub(crate) type KeyCipherFn = Box<dyn Fn(&str) -> io::Result<String> + Send + Sync>;

pub(crate) struct KeyOps {
    pub local_key_exists: Box<dyn Fn() -> bool + Send + Sync>,
    pub encrypt_check: KeyCipherFn,
    pub decrypt_check: KeyCipherFn,
}

impl KeyOps {
    pub(crate) fn production() -> Self {
        Self {
            local_key_exists: Box::new(|| {
                has_explicit_master_key() || local_master_key_path().is_ok_and(|p| p.exists())
            }),
            encrypt_check: Box::new(|text| encrypt(text).map_err(|e| io::Error::other(e.to_string()))),
            decrypt_check: Box::new(|cipher| decrypt(cipher).map_err(|e| io::Error::other(e.to_string()))),
        }
    }
}

fn local_master_key_path() -> io::Result<PathBuf> {
    if let Some(dir) = config_dir_override() {
        return Ok(dir.join("master.key"));
    }
    Ok(get_or_create_config_dir()?.join("master.key"))
}

fn resolve_local_audit_path(data_dir: &std::path::Path) -> Option<PathBuf> {
    match std::env::var(audit::LOG_ENV) {
        Ok(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                Some(data_dir.join("audit.log"))
            } else if trimmed == audit::OFF {
                None
            } else {
                Some(PathBuf::from(trimmed))
            }
        }
        Err(_) => Some(data_dir.join("audit.log")),
    }
}

/// Entry point for `zedis-bridge backup`.
pub async fn run_backup() -> Result<(), Box<dyn std::error::Error>> {
    let env_store = std::env::var(STORE_ENV).ok();
    let action = parse_backup_args(std::env::args().skip(2), env_store.as_deref()).map_err(io::Error::other)?;
    let options = match action {
        BackupAction::Help => {
            print_backup_help();
            return Ok(());
        }
        BackupAction::Run(options) => options,
    };

    install_crypto_provider();
    disable_keychain();
    let _ = master_key::install_from_flags(options.master_key.clone()).await?;

    let data_dir = get_or_create_config_dir()?;
    let keys = KeyOps::production();
    let manifest = match options.store_url.as_deref() {
        Some(url) if is_redis_url(url) => {
            let store = RedisStore::connect_without_init(url).await?;
            create_backup_with(&store, &options, &keys).await?
        }
        Some(url) => {
            let store = SqlStore::connect_without_migrate(url).await?;
            create_backup_with(&store, &options, &keys).await?
        }
        None => {
            let store = LocalBackupStore::new(data_dir.clone(), resolve_local_audit_path(&data_dir));
            create_backup_with(&store, &options, &keys).await?
        }
    };

    println!(
        "Backup written to {} (from {}, format v{}, sha256 {}):",
        options.output.display(),
        display_store(options.store_url.as_deref(), &data_dir),
        manifest.format_version,
        manifest.payload_sha256
    );
    println!("{}", manifest.counts);
    println!();
    println!("Keep master.key backed up separately; this archive does not contain it.");
    Ok(())
}

/// Entry point for `zedis-bridge restore`.
pub async fn run_restore() -> Result<(), Box<dyn std::error::Error>> {
    let env_store = std::env::var(STORE_ENV).ok();
    let action = parse_restore_args(std::env::args().skip(2), env_store.as_deref()).map_err(io::Error::other)?;
    let options = match action {
        RestoreAction::Help => {
            print_restore_help();
            return Ok(());
        }
        RestoreAction::Run(options) => options,
    };

    install_crypto_provider();
    disable_keychain();
    let _ = master_key::install_from_flags(options.master_key.clone()).await?;

    let data_dir = get_or_create_config_dir()?;
    let keys = KeyOps::production();
    let (manifest, warnings) = match options.store_url.as_deref() {
        Some(url) if is_redis_url(url) => {
            let store = RedisStore::connect_without_init(url).await?;
            restore_backup_with(&store, &options, &keys).await?
        }
        Some(url) => {
            let store = SqlStore::connect_without_migrate(url).await?;
            restore_backup_with(&store, &options, &keys).await?
        }
        None => {
            let store = LocalBackupStore::new(data_dir.clone(), resolve_local_audit_path(&data_dir));
            restore_backup_with(&store, &options, &keys).await?
        }
    };

    println!(
        "Restored {} into {} (source {}, format v{}, sha256 {}):",
        options.input.display(),
        display_store(options.store_url.as_deref(), &data_dir),
        manifest.source_backend,
        manifest.format_version,
        manifest.payload_sha256
    );
    println!("{}", manifest.counts);
    for warning in warnings {
        println!("Note: {warning}");
    }
    Ok(())
}

fn print_backup_help() {
    println!(
        "zedis-bridge backup --output <path> [--store <url>] [--no-audit] \
         [--master-key-file <path> | --master-key-command <cmd>]"
    );
    println!();
    println!("Exports a consistent gzip-compressed archive of accounts, invitations,");
    println!("signup requests, sealed server entries, scripts, page data, key notes,");
    println!("live sealed recycle-bin entries, metrics samples, any waiting setup token,");
    println!("and audit entries (--no-audit omits audit) from --store ({STORE_ENV}),");
    println!("or the local data directory (ZEDIS_CONFIG_DIR) when unset.");
    println!();
    println!("Never embeds master.key; writes a master_key_check seal and SHA-256 digest");
    println!("with atomic 0600 permissions on Unix.");
}

fn print_restore_help() {
    println!(
        "zedis-bridge restore --input <path> [--store <url>] [--force] \
         [--master-key-file <path> | --master-key-command <cmd>]"
    );
    println!();
    println!("Verifies archive SHA-256 integrity and master.key decryption BEFORE");
    println!("touching --store ({STORE_ENV}) or the local directory (ZEDIS_CONFIG_DIR).");
    println!("Refuses non-empty targets unless --force is passed (which replaces existing");
    println!("domain state cleanly across local, SQL, and Redis/Valkey stores).");
}

fn take_value<I>(flag: &str, iter: &mut I) -> Result<String, String>
where
    I: Iterator<Item = String>,
{
    let val = iter.next().ok_or_else(|| format!("{flag} requires a value"))?;
    let trimmed = val.trim();
    if trimmed.is_empty() {
        return Err(format!("{flag} requires a non-empty value"));
    }
    Ok(trimmed.to_string())
}

pub(crate) fn parse_backup_args<I>(args: I, env_store: Option<&str>) -> Result<BackupAction, String>
where
    I: IntoIterator<Item = String>,
{
    let mut iter = args.into_iter();
    let mut output: Option<PathBuf> = None;
    let mut store_flag: Option<String> = None;
    let mut include_audit = true;
    let mut master_key = ExternalKeyFlags::default();

    while let Some(arg) = iter.next() {
        if arg == "--help" || arg == "-h" {
            return Ok(BackupAction::Help);
        }
        if master_key.try_take(&arg, &mut iter)? {
            continue;
        }
        if arg == "--no-audit" {
            include_audit = false;
        } else if arg == "--output" {
            output = Some(PathBuf::from(take_value("--output", &mut iter)?));
        } else if let Some(val) = arg.strip_prefix("--output=") {
            let trimmed = val.trim();
            if trimmed.is_empty() {
                return Err("--output requires a non-empty value".to_string());
            }
            output = Some(PathBuf::from(trimmed));
        } else if arg == "--store" {
            store_flag = Some(take_value("--store", &mut iter)?);
        } else if let Some(val) = arg.strip_prefix("--store=") {
            let trimmed = val.trim();
            if trimmed.is_empty() {
                return Err("--store requires a non-empty value".to_string());
            }
            store_flag = Some(trimmed.to_string());
        } else {
            return Err(format!("unknown argument for backup: {arg}"));
        }
    }

    let output = output.ok_or_else(|| "backup requires --output <path>".to_string())?;
    let store_url = store_flag.or_else(|| env_store.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string));

    Ok(BackupAction::Run(BackupOptions {
        output,
        store_url,
        include_audit,
        master_key,
    }))
}

pub(crate) fn parse_restore_args<I>(args: I, env_store: Option<&str>) -> Result<RestoreAction, String>
where
    I: IntoIterator<Item = String>,
{
    let mut iter = args.into_iter();
    let mut input: Option<PathBuf> = None;
    let mut store_flag: Option<String> = None;
    let mut force = false;
    let mut master_key = ExternalKeyFlags::default();

    while let Some(arg) = iter.next() {
        if arg == "--help" || arg == "-h" {
            return Ok(RestoreAction::Help);
        }
        if master_key.try_take(&arg, &mut iter)? {
            continue;
        }
        if arg == "--force" {
            force = true;
        } else if arg == "--input" {
            input = Some(PathBuf::from(take_value("--input", &mut iter)?));
        } else if let Some(val) = arg.strip_prefix("--input=") {
            let trimmed = val.trim();
            if trimmed.is_empty() {
                return Err("--input requires a non-empty value".to_string());
            }
            input = Some(PathBuf::from(trimmed));
        } else if arg == "--store" {
            store_flag = Some(take_value("--store", &mut iter)?);
        } else if let Some(val) = arg.strip_prefix("--store=") {
            let trimmed = val.trim();
            if trimmed.is_empty() {
                return Err("--store requires a non-empty value".to_string());
            }
            store_flag = Some(trimmed.to_string());
        } else {
            return Err(format!("unknown argument for restore: {arg}"));
        }
    }

    let input = input.ok_or_else(|| "restore requires --input <path>".to_string())?;
    let store_url = store_flag.or_else(|| env_store.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string));

    Ok(RestoreAction::Run(RestoreOptions {
        input,
        store_url,
        force,
        master_key,
    }))
}

fn verify_sealed_check(cipher: &str, keys: &KeyOps, context: &str) -> io::Result<()> {
    if !(keys.local_key_exists)() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{context}: master.key was not found in the config directory"),
        ));
    }
    match (keys.decrypt_check)(cipher) {
        Ok(text) if text == MASTER_KEY_CHECK_TEXT => Ok(()),
        _ => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "{context}: active master.key does not decrypt master_key_check; \
                 provide the exact master.key used when the store/backup was sealed"
            ),
        )),
    }
}

pub(crate) async fn create_backup_with<T: BackupTarget>(
    target: &T,
    options: &BackupOptions,
    keys: &KeyOps,
) -> io::Result<BackupManifest> {
    if let Some(existing_check) = target.read_master_key_check().await? {
        verify_sealed_check(&existing_check, keys, "cannot back up store")?;
    }

    let payload = target.export_backup(options.include_audit).await?;
    let sealed_check = (keys.encrypt_check)(MASTER_KEY_CHECK_TEXT)?;
    let archive_bytes = seal_archive(target.kind(), sealed_check, payload)?;
    let (manifest, _) = open_archive(&archive_bytes)?;
    write_atomic_0600(&options.output, &archive_bytes)?;
    Ok(manifest)
}

pub(crate) async fn restore_backup_with<T: BackupTarget>(
    target: &T,
    options: &RestoreOptions,
    keys: &KeyOps,
) -> io::Result<(BackupManifest, Vec<String>)> {
    let raw_bytes = fs::read(&options.input)?;
    let (manifest, payload) = open_archive(&raw_bytes)?;

    verify_sealed_check(&manifest.master_key_check, keys, "cannot verify backup archive")?;

    if let Some(target_check) = target.read_master_key_check().await? {
        verify_sealed_check(&target_check, keys, "target store master.key mismatch")?;
    }

    if !options.force && !target.is_domain_empty().await? {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!(
                "target store ({}) is not empty; pass --force to replace existing data",
                target.redacted_location()
            ),
        ));
    }

    let warnings = target.restore_backup(&payload, options.force).await?;
    target.ensure_master_key_sealed().await?;
    Ok((manifest, warnings))
}
