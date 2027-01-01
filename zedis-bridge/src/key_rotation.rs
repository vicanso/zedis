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

//! `zedis-bridge rotate-key`: pre-verified master-key rotation across local
//! `data_dir` (`redis-servers.toml`, `bridge-trash/`, `master.key`), SQL
//! (`PostgreSQL` / `MySQL`), and `Redis` / `Valkey` stores.

use crate::accounts::{AccountRecord, read_accounts_file, reencrypt_account_mfa, write_accounts_file};
use crate::backup::archive::write_atomic_0600;
use crate::master_key::{
    DEFAULT_COMMAND_TIMEOUT, ExternalKeyInputs, read_key_from_command, read_key_from_file, resolve_external_key,
};
use crate::redis_store::{RedisStore, is_redis_url};
use crate::sql::{MASTER_KEY_CHECK_TEXT, STORE_ENV, SqlStore, redacted};
use crate::store::local_paths as at;
use crate::trash::{LocalTrash, Meta};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use zedis_connection::string::{decrypt_bytes_with_key, decrypt_with_key, encrypt_bytes_with_key, encrypt_with_key};
use zedis_connection::{
    RedisServer, disable_keychain, encode_master_key, generate_master_key, install_crypto_provider,
    reencrypt_server_secrets,
};
use zedis_core::fs::get_or_create_config_dir;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum OldKeySource {
    File(PathBuf),
    Command(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NewKeySource {
    File(PathBuf),
    Command(String),
    Generate,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RotateOptions {
    pub old_key: Option<OldKeySource>,
    pub new_key: NewKeySource,
    pub store_url: Option<String>,
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RotateAction {
    Help,
    Run(RotateOptions),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RotationSummary {
    pub store_label: String,
    pub master_key_check_present: bool,
    pub servers_count: usize,
    pub mfa_accounts_count: usize,
    pub live_trash_count: usize,
    pub legacy_unsealed_trash_count: usize,
}

pub(crate) struct RotatedAccount {
    pub record: AccountRecord,
    pub json_doc: String,
}

pub(crate) struct RotatedServer {
    pub id: String,
    pub server: RedisServer,
    pub json_doc: String,
}

pub(crate) struct RotatedTrash {
    pub server_id: String,
    pub id: String,
    pub meta_json_if_upgraded: Option<String>,
    pub payload: Vec<u8>,
}

pub(crate) struct RawRotationSnapshot {
    pub store_label: String,
    pub master_key_check: Option<String>,
    pub servers: Vec<(String, RedisServer)>,
    pub accounts: Vec<AccountRecord>,
    pub live_trash: Vec<(String, Meta, Vec<u8>)>,
}

pub(crate) struct PreparedRotation {
    pub summary: RotationSummary,
    pub new_master_key_check: String,
    pub servers: Vec<RotatedServer>,
    pub accounts: Vec<RotatedAccount>,
    pub trash: Vec<RotatedTrash>,
}

#[derive(Debug, Default, Deserialize, Serialize)]
struct RawServersToml {
    #[serde(default)]
    servers: Vec<RedisServer>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ResolvedOldOrigin {
    External(String),
    LocalKeyFile(PathBuf),
}

/// Entry point for `zedis-bridge rotate-key`.
pub async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let env_store = std::env::var(STORE_ENV).ok();
    let action = parse_rotate_args(std::env::args().skip(2), env_store.as_deref()).map_err(io::Error::other)?;
    let options = match action {
        RotateAction::Help => {
            print_help();
            return Ok(());
        }
        RotateAction::Run(options) => options,
    };

    install_crypto_provider();
    disable_keychain();

    let data_dir = get_or_create_config_dir()?;
    let env_inputs = ExternalKeyInputs::env_only();
    let (old_key, old_origin) = resolve_old_key(&options.old_key, &env_inputs, &data_dir)?;
    let new_key = resolve_new_key(&options.new_key, &old_origin)?;

    let summary = match options.store_url.as_deref() {
        Some(url) if is_redis_url(url) => {
            let store = RedisStore::connect_without_init(url).await?;
            let snapshot = store.export_rotation_snapshot().await?;
            let prepared = prepare_rotation(snapshot, &old_key, &new_key)?;
            if !options.dry_run {
                store.apply_rotation(&prepared).await?;
                if matches!(options.new_key, NewKeySource::Generate)
                    && let ResolvedOldOrigin::LocalKeyFile(path) = &old_origin
                {
                    write_rotated_key_files(path, &old_key, &new_key)?;
                }
            }
            prepared.summary
        }
        Some(url) => {
            let store = SqlStore::connect_without_migrate(url).await?;
            let (snapshot, schema_ready) = store.export_rotation_snapshot(options.dry_run).await?;
            let prepared = prepare_rotation(snapshot, &old_key, &new_key)?;
            if !options.dry_run && schema_ready {
                store.apply_rotation(&prepared).await?;
                if matches!(options.new_key, NewKeySource::Generate)
                    && let ResolvedOldOrigin::LocalKeyFile(path) = &old_origin
                {
                    write_rotated_key_files(path, &old_key, &new_key)?;
                }
            }
            prepared.summary
        }
        None => run_local_rotation_at(&data_dir, &old_key, &new_key, &options, &old_origin)?,
    };

    print_summary(&summary, &options, &old_origin);
    Ok(())
}

fn print_help() {
    println!(
        "zedis-bridge rotate-key [--old-key-file <path> | --old-key-command <cmd>] \
         [--new-key-file <path> | --new-key-command <cmd> | --generate] [--store <url>] [--dry-run]"
    );
    println!();
    println!("Rotates the 256-bit master key used for server credentials, live recycle-bin");
    println!("payloads, and SQL/Redis master_key_check verification.");
    println!();
    println!("Key selection:");
    println!("  --old-key-* omitted  Uses ZEDIS_BRIDGE_MASTER_KEY* env vars if set, else");
    println!("                       <data_dir>/master.key (never falls back silently).");
    println!("  --new-key-file       Read the replacement key (32-byte Base64 or 64-char hex).");
    println!("  --new-key-command    Execute a command whose stdout outputs the replacement key.");
    println!("  --generate           Generate a new local <data_dir>/master.key (0600) and");
    println!("                       preserve the previous key in <data_dir>/master.key.bak (0600).");
    println!();
    println!("Safety:");
    println!("  Verifies that old_key decrypts master_key_check, every server document's");
    println!("  secrets, and every live recycle-bin payload BEFORE writing anything.");
    println!("  --dry-run prints verified counts and performs zero writes.");
}

fn take_non_empty<I>(flag: &str, iter: &mut I) -> Result<String, String>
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

fn parse_flag_value<I>(arg: &str, name: &str, iter: &mut I) -> Result<Option<String>, String>
where
    I: Iterator<Item = String>,
{
    if arg == name {
        return take_non_empty(name, iter).map(Some);
    }
    if let Some(raw) = arg.strip_prefix(name).and_then(|rest| rest.strip_prefix('=')) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(format!("{name} requires a non-empty value"));
        }
        return Ok(Some(trimmed.to_string()));
    }
    Ok(None)
}

fn set_unique<T>(slot: &mut Option<T>, val: T, err_msg: &str) -> Result<(), String> {
    if slot.is_some() {
        return Err(err_msg.to_string());
    }
    *slot = Some(val);
    Ok(())
}

pub(crate) fn parse_rotate_args<I>(args: I, env_store: Option<&str>) -> Result<RotateAction, String>
where
    I: IntoIterator<Item = String>,
{
    let mut iter = args.into_iter();
    let mut old_key: Option<OldKeySource> = None;
    let mut new_key: Option<NewKeySource> = None;
    let mut store_flag: Option<String> = None;
    let mut dry_run = false;

    while let Some(arg) = iter.next() {
        if arg == "--help" || arg == "-h" {
            return Ok(RotateAction::Help);
        }
        if arg == "--dry-run" {
            dry_run = true;
            continue;
        }
        if arg == "--generate" {
            set_unique(
                &mut new_key,
                NewKeySource::Generate,
                "specify only one of --new-key-file, --new-key-command, or --generate",
            )?;
            continue;
        }
        if let Some(v) = parse_flag_value(&arg, "--old-key-file", &mut iter)? {
            set_unique(
                &mut old_key,
                OldKeySource::File(PathBuf::from(v)),
                "specify at most one of --old-key-file or --old-key-command",
            )?;
        } else if let Some(v) = parse_flag_value(&arg, "--old-key-command", &mut iter)? {
            set_unique(
                &mut old_key,
                OldKeySource::Command(v),
                "specify at most one of --old-key-file or --old-key-command",
            )?;
        } else if let Some(v) = parse_flag_value(&arg, "--new-key-file", &mut iter)? {
            set_unique(
                &mut new_key,
                NewKeySource::File(PathBuf::from(v)),
                "specify only one of --new-key-file, --new-key-command, or --generate",
            )?;
        } else if let Some(v) = parse_flag_value(&arg, "--new-key-command", &mut iter)? {
            set_unique(
                &mut new_key,
                NewKeySource::Command(v),
                "specify only one of --new-key-file, --new-key-command, or --generate",
            )?;
        } else if let Some(v) = parse_flag_value(&arg, "--store", &mut iter)? {
            store_flag = Some(v);
        } else {
            return Err(format!("unknown argument for rotate-key: {arg}"));
        }
    }

    let new_key = new_key.ok_or("rotate-key requires --new-key-file <path>, --new-key-command <cmd>, or --generate")?;
    let store_url = store_flag.or_else(|| env_store.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string));

    Ok(RotateAction::Run(RotateOptions {
        old_key,
        new_key,
        store_url,
        dry_run,
    }))
}

fn resolve_old_key(
    explicit: &Option<OldKeySource>,
    env_inputs: &ExternalKeyInputs,
    data_dir: &Path,
) -> io::Result<([u8; 32], ResolvedOldOrigin)> {
    match explicit {
        Some(OldKeySource::File(path)) => {
            let key = read_key_from_file(path)?;
            Ok((key, ResolvedOldOrigin::External("--old-key-file".to_string())))
        }
        Some(OldKeySource::Command(cmd)) => {
            let key = read_key_from_command(cmd, DEFAULT_COMMAND_TIMEOUT)?;
            Ok((key, ResolvedOldOrigin::External("--old-key-command".to_string())))
        }
        None => {
            if let Some(resolved) = resolve_external_key(env_inputs, DEFAULT_COMMAND_TIMEOUT)? {
                return Ok((
                    resolved.key,
                    ResolvedOldOrigin::External(resolved.source.label().to_string()),
                ));
            }
            let local_path = data_dir.join("master.key");
            if !local_path.exists() {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!(
                        "cannot resolve current master key: {} does not exist and no --old-key-* or \
                         ZEDIS_BRIDGE_MASTER_KEY* env var is configured",
                        local_path.display()
                    ),
                ));
            }
            let key = read_key_from_file(&local_path)?;
            Ok((key, ResolvedOldOrigin::LocalKeyFile(local_path)))
        }
    }
}

fn resolve_new_key(source: &NewKeySource, old_origin: &ResolvedOldOrigin) -> io::Result<[u8; 32]> {
    match source {
        NewKeySource::File(path) => read_key_from_file(path),
        NewKeySource::Command(cmd) => read_key_from_command(cmd, DEFAULT_COMMAND_TIMEOUT),
        NewKeySource::Generate => match old_origin {
            ResolvedOldOrigin::LocalKeyFile(_) => Ok(generate_master_key()),
            ResolvedOldOrigin::External(origin) => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "--generate rotates the local <data_dir>/master.key file and cannot be used when the \
                     current key comes from {origin}; pass --new-key-file or --new-key-command instead"
                ),
            )),
        },
    }
}

pub(crate) fn prepare_rotation(
    snapshot: RawRotationSnapshot,
    old_key: &[u8; 32],
    new_key: &[u8; 32],
) -> io::Result<PreparedRotation> {
    let master_key_check_present = snapshot.master_key_check.is_some();
    if let Some(cipher) = &snapshot.master_key_check {
        let plain = decrypt_with_key(old_key, cipher).map_err(|_| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                "current master key does not decrypt master_key_check",
            )
        })?;
        if plain != MASTER_KEY_CHECK_TEXT {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "decrypted master_key_check text does not match expected marker",
            ));
        }
    }

    let new_master_key_check =
        encrypt_with_key(new_key, MASTER_KEY_CHECK_TEXT).map_err(|e| io::Error::other(e.to_string()))?;

    let mut rotated_servers = Vec::with_capacity(snapshot.servers.len());
    for (id, mut server) in snapshot.servers {
        reencrypt_server_secrets(&mut server, old_key, new_key).map_err(|e| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("cannot decrypt secrets for server '{}' ({id}): {e}", server.name),
            )
        })?;
        let json_doc = serde_json::to_string(&server).map_err(io::Error::other)?;
        rotated_servers.push(RotatedServer { id, server, json_doc });
    }

    let mut rotated_accounts = Vec::new();
    for mut account in snapshot.accounts {
        let had_mfa = reencrypt_account_mfa(&mut account, old_key, new_key).map_err(|e| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("cannot decrypt MFA secret for account '{}': {e}", account.name),
            )
        })?;
        if had_mfa {
            let json_doc = serde_json::to_string(&account).map_err(io::Error::other)?;
            rotated_accounts.push(RotatedAccount {
                record: account,
                json_doc,
            });
        }
    }

    let mut rotated_trash = Vec::with_capacity(snapshot.live_trash.len());
    let mut legacy_unsealed_trash_count = 0usize;
    for (server_id, mut meta, payload) in snapshot.live_trash {
        let entry_id = meta.id.clone();
        let (new_payload, meta_json_if_upgraded) = if meta.sealed {
            let plain = decrypt_bytes_with_key(old_key, &payload).map_err(|e| {
                io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("cannot decrypt live recycle-bin entry {entry_id} for server {server_id}: {e}"),
                )
            })?;
            let sealed = encrypt_bytes_with_key(new_key, &plain).map_err(|e| io::Error::other(e.to_string()))?;
            (sealed, None)
        } else {
            legacy_unsealed_trash_count += 1;
            let sealed = encrypt_bytes_with_key(new_key, &payload).map_err(|e| io::Error::other(e.to_string()))?;
            meta.sealed = true;
            let meta_json = serde_json::to_string(&meta).map_err(io::Error::other)?;
            (sealed, Some(meta_json))
        };
        rotated_trash.push(RotatedTrash {
            server_id,
            id: entry_id,
            meta_json_if_upgraded,
            payload: new_payload,
        });
    }

    Ok(PreparedRotation {
        summary: RotationSummary {
            store_label: snapshot.store_label,
            master_key_check_present,
            servers_count: rotated_servers.len(),
            mfa_accounts_count: rotated_accounts.len(),
            live_trash_count: rotated_trash.len(),
            legacy_unsealed_trash_count,
        },
        new_master_key_check,
        servers: rotated_servers,
        accounts: rotated_accounts,
        trash: rotated_trash,
    })
}

fn export_local_snapshot(data_dir: &Path) -> io::Result<(RawRotationSnapshot, bool)> {
    let servers_path = data_dir.join(at::SERVERS);
    let mut servers_had_file = false;
    let servers = match fs::read_to_string(&servers_path) {
        Ok(text) => {
            servers_had_file = true;
            if text.trim().is_empty() {
                Vec::new()
            } else {
                toml::from_str::<RawServersToml>(&text)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?
                    .servers
                    .into_iter()
                    .map(|s| (s.id.clone(), s))
                    .collect()
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(e),
    };

    let trash_store = LocalTrash::new(data_dir.join(at::TRASH));
    let mut live_trash = Vec::new();
    for server_id in trash_store.servers() {
        for meta in trash_store.list(&server_id) {
            if let Some((entry_meta, payload)) = trash_store.get(&server_id, &meta.id) {
                live_trash.push((server_id.clone(), entry_meta, payload));
            }
        }
    }

    let accounts = read_accounts_file(&data_dir.join(at::ACCOUNTS))?.accounts;

    Ok((
        RawRotationSnapshot {
            store_label: data_dir.display().to_string(),
            master_key_check: None,
            servers,
            accounts,
            live_trash,
        },
        servers_had_file,
    ))
}

fn commit_local_rotation(data_dir: &Path, prepared: &PreparedRotation, servers_had_file: bool) -> io::Result<()> {
    let servers_path = data_dir.join(at::SERVERS);
    if servers_had_file || !prepared.servers.is_empty() {
        let servers: Vec<RedisServer> = prepared.servers.iter().map(|s| s.server.clone()).collect();
        let toml_text = toml::to_string(&RawServersToml { servers }).map_err(io::Error::other)?;
        write_atomic_0600(&servers_path, toml_text.as_bytes())?;
    }

    if !prepared.accounts.is_empty() {
        let accounts_path = data_dir.join(at::ACCOUNTS);
        let mut accounts_file = read_accounts_file(&accounts_path)?;
        for rotated in &prepared.accounts {
            if let Some(slot) = accounts_file
                .accounts
                .iter_mut()
                .find(|a| a.name == rotated.record.name)
            {
                *slot = rotated.record.clone();
            }
        }
        write_accounts_file(&accounts_path, &accounts_file)?;
    }

    let trash_root = data_dir.join(at::TRASH);
    for item in &prepared.trash {
        let dir = trash_root.join(&item.server_id);
        write_atomic_0600(&dir.join(format!("{}.dump", item.id)), &item.payload)?;
        if let Some(meta_json) = &item.meta_json_if_upgraded {
            write_atomic_0600(&dir.join(format!("{}.json", item.id)), meta_json.as_bytes())?;
        }
    }
    Ok(())
}

fn write_rotated_key_files(key_path: &Path, old_key: &[u8; 32], new_key: &[u8; 32]) -> io::Result<()> {
    let mut bak_name = key_path.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    bak_name.push(".bak");
    let bak_path = key_path.with_file_name(bak_name);

    write_atomic_0600(&bak_path, encode_master_key(old_key).as_bytes())?;
    write_atomic_0600(key_path, encode_master_key(new_key).as_bytes())?;
    Ok(())
}

fn run_local_rotation_at(
    data_dir: &Path,
    old_key: &[u8; 32],
    new_key: &[u8; 32],
    options: &RotateOptions,
    old_origin: &ResolvedOldOrigin,
) -> io::Result<RotationSummary> {
    let (snapshot, servers_had_file) = export_local_snapshot(data_dir)?;
    let prepared = prepare_rotation(snapshot, old_key, new_key)?;
    if !options.dry_run {
        commit_local_rotation(data_dir, &prepared, servers_had_file)?;
        if matches!(options.new_key, NewKeySource::Generate)
            && let ResolvedOldOrigin::LocalKeyFile(path) = old_origin
        {
            write_rotated_key_files(path, old_key, new_key)?;
        }
    }
    Ok(prepared.summary)
}

fn print_summary(summary: &RotationSummary, options: &RotateOptions, old_origin: &ResolvedOldOrigin) {
    let target = match options.store_url.as_deref() {
        Some(url) => format!("{} ({})", redacted(url), summary.store_label),
        None => summary.store_label.clone(),
    };
    let mode = if options.dry_run { "Dry-run verified" } else { "Rotated" };
    println!("{mode} master key state for {target}:");
    println!("  Servers verified/rotated:          {}", summary.servers_count);
    if summary.mfa_accounts_count > 0 {
        println!("  MFA secrets verified/rotated:      {}", summary.mfa_accounts_count);
    }
    println!("  Live recycle-bin payloads:         {}", summary.live_trash_count);
    if summary.legacy_unsealed_trash_count > 0 {
        println!(
            "  Legacy unsealed trash entries:     {} (sealed with new key)",
            summary.legacy_unsealed_trash_count
        );
    }
    if options.store_url.is_some() {
        println!(
            "  master_key_check:                  {}",
            if summary.master_key_check_present {
                if options.dry_run {
                    "verified"
                } else {
                    "verified and updated"
                }
            } else if options.dry_run {
                "absent (would be sealed)"
            } else {
                "sealed"
            }
        );
    }
    if matches!(options.new_key, NewKeySource::Generate)
        && let ResolvedOldOrigin::LocalKeyFile(path) = old_origin
    {
        if options.dry_run {
            println!("  Local key file (dry-run):          would rotate {}", path.display());
        } else {
            println!("  Local key file:                    rotated {}", path.display());
            println!("  Previous key backup (0600):        {}.bak", path.display());
        }
    }
    if options.dry_run {
        println!();
        println!("Dry-run complete: no changes were written.");
    } else if options.store_url.is_some() {
        println!();
        println!("Distribute the new master key to all bridge instances and perform a rolling restart.");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::TrashBackend;
    use crate::trash::{MAX_BYTES, MAX_ENTRIES, cutoff_ms, now_ms};
    use zedis_connection::{parse_master_key, seal_server_secrets_with_key};

    fn scratch_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("zedis-rotate-{name}-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&dir).expect("create scratch dir");
        dir
    }

    fn write_test_key(path: &Path, key: &[u8; 32]) {
        write_atomic_0600(path, encode_master_key(key).as_bytes()).expect("write test key");
    }

    fn seed_local_dir(dir: &Path, key: &[u8; 32]) -> (String, String) {
        let mut srv = RedisServer {
            id: "srv-1".to_string(),
            name: "prod".to_string(),
            host: "127.0.0.1".to_string(),
            port: 6379,
            password: Some("redis-pw".to_string()),
            sentinel_password: Some("sent-pw".to_string()),
            ssh_password: Some("ssh-pw".to_string()),
            ssh_key: Some("ssh-pem".to_string()),
            ssh_key_passphrase: Some("ssh-pass".to_string()),
            client_key: Some("client-pem".to_string()),
            client_key_passphrase: Some("client-pass".to_string()),
            ..Default::default()
        };
        seal_server_secrets_with_key(&mut srv, key).expect("seal server");
        let toml_text = toml::to_string(&RawServersToml { servers: vec![srv] }).expect("serialize toml");
        write_atomic_0600(&dir.join(at::SERVERS), toml_text.as_bytes()).expect("write servers toml");

        let trash = LocalTrash::new(dir.join(at::TRASH));
        let now = now_ms();
        let cutoff = cutoff_ms(now);

        let live_id = uuid::Uuid::now_v7().simple().to_string();
        let live_meta = Meta {
            id: live_id.clone(),
            key: "live:key".to_string(),
            db: 0,
            pttl_ms: -1,
            deleted_at_ms: now,
            deleted_by: "alice".to_string(),
            size: 12,
            sealed: true,
        };
        let live_sealed = encrypt_bytes_with_key(key, b"live-payload").expect("seal live payload");
        trash
            .write_sealed("srv-1", &live_meta, &live_sealed, cutoff, MAX_ENTRIES, MAX_BYTES)
            .expect("write live trash");

        let sealed_active = encrypt_with_key(key, "JBSWY3DPEHPK3PXP").expect("seal active mfa");
        let sealed_pending = encrypt_with_key(key, "KRSXG5CTMVRXEZLU").expect("seal pending mfa");
        let accounts_file = crate::accounts::AccountsFile {
            accounts: vec![AccountRecord {
                name: "alice".to_string(),
                role: crate::accounts::Role::Admin,
                version: 1,
                mfa_secret_sealed: Some(sealed_active),
                mfa_pending_sealed: Some(sealed_pending),
                ..Default::default()
            }],
            ..Default::default()
        };
        write_accounts_file(&dir.join(at::ACCOUNTS), &accounts_file).expect("write accounts");

        // Expired entry encrypted with another stale key must not break live rotation.
        let expired_id = uuid::Uuid::now_v7().simple().to_string();
        let expired_meta = Meta {
            id: expired_id.clone(),
            key: "old:key".to_string(),
            db: 0,
            pttl_ms: -1,
            deleted_at_ms: cutoff - 10_000,
            deleted_by: "alice".to_string(),
            size: 7,
            sealed: true,
        };
        let trash_dir = dir.join(at::TRASH).join("srv-1");
        fs::write(trash_dir.join(format!("{expired_id}.dump")), b"stale-cipher").expect("write expired dump");
        fs::write(
            trash_dir.join(format!("{expired_id}.json")),
            serde_json::to_vec(&expired_meta).expect("json"),
        )
        .expect("write expired json");

        (live_id, expired_id)
    }

    #[test]
    fn cli_parses_rotate_key_flags_conflicts_and_help() {
        let args = |items: &[&str]| items.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();

        assert_eq!(parse_rotate_args(args(&["--help"]), None), Ok(RotateAction::Help));
        assert_eq!(
            parse_rotate_args(args(&["-h", "--generate"]), None),
            Ok(RotateAction::Help)
        );

        let gen_run = parse_rotate_args(
            args(&["--generate", "--dry-run"]),
            Some("postgres://user:pass@db/zedis"),
        )
        .expect("valid generate + dry-run");
        assert_eq!(
            gen_run,
            RotateAction::Run(RotateOptions {
                old_key: None,
                new_key: NewKeySource::Generate,
                store_url: Some("postgres://user:pass@db/zedis".to_string()),
                dry_run: true,
            })
        );

        let cmd_run = parse_rotate_args(
            args(&[
                "--old-key-file=/tmp/old",
                "--new-key-command",
                "vault read key",
                "--store=redis://127.0.0.1:6379",
            ]),
            None,
        )
        .expect("valid old file + new cmd");
        assert_eq!(
            cmd_run,
            RotateAction::Run(RotateOptions {
                old_key: Some(OldKeySource::File(PathBuf::from("/tmp/old"))),
                new_key: NewKeySource::Command("vault read key".to_string()),
                store_url: Some("redis://127.0.0.1:6379".to_string()),
                dry_run: false,
            })
        );

        // Missing new key, conflicting old/new sources, and unknown flag.
        assert!(parse_rotate_args(args(&["--dry-run"]), None).is_err());
        assert!(
            parse_rotate_args(
                args(&["--old-key-file", "/a", "--old-key-command", "c", "--generate"]),
                None
            )
            .is_err()
        );
        assert!(parse_rotate_args(args(&["--new-key-file", "/b", "--generate"]), None).is_err());
        assert!(parse_rotate_args(args(&["--unknown", "--generate"]), None).is_err());
    }

    #[test]
    fn rotate_key_dry_run_makes_zero_writes_and_full_rotation_reseals_and_backs_up_key() {
        let dir = scratch_dir("local");
        let old_key = [0x12u8; 32];
        let new_key = [0x34u8; 32];
        let key_path = dir.join("master.key");
        write_test_key(&key_path, &old_key);
        let (live_id, _expired_id) = seed_local_dir(&dir, &old_key);

        let servers_before = fs::read(dir.join(at::SERVERS)).expect("servers before");
        let trash_before =
            fs::read(dir.join(at::TRASH).join("srv-1").join(format!("{live_id}.dump"))).expect("trash before");
        let accounts_before = fs::read(dir.join(at::ACCOUNTS)).expect("accounts before");
        let key_before = fs::read(&key_path).expect("key before");

        let old_origin = ResolvedOldOrigin::LocalKeyFile(key_path.clone());
        let dry_opts = RotateOptions {
            old_key: None,
            new_key: NewKeySource::Generate,
            store_url: None,
            dry_run: true,
        };
        let dry_summary =
            run_local_rotation_at(&dir, &old_key, &new_key, &dry_opts, &old_origin).expect("dry-run succeeds");
        assert_eq!(dry_summary.servers_count, 1);
        assert_eq!(dry_summary.mfa_accounts_count, 1);
        assert_eq!(dry_summary.live_trash_count, 1);
        assert!(!dir.join("master.key.bak").exists(), "dry-run must not write .bak");
        assert_eq!(
            fs::read(dir.join(at::SERVERS)).expect("servers after dry"),
            servers_before
        );
        assert_eq!(
            fs::read(dir.join(at::ACCOUNTS)).expect("accounts after dry"),
            accounts_before
        );
        assert_eq!(
            fs::read(dir.join(at::TRASH).join("srv-1").join(format!("{live_id}.dump"))).expect("trash after dry"),
            trash_before
        );
        assert_eq!(fs::read(&key_path).expect("key after dry"), key_before);

        // Wrong old_key must abort before touching anything.
        let wrong_key = [0x99u8; 32];
        let real_opts = RotateOptions {
            dry_run: false,
            ..dry_opts
        };
        assert!(run_local_rotation_at(&dir, &wrong_key, &new_key, &real_opts, &old_origin).is_err());
        assert!(!dir.join("master.key.bak").exists());
        assert_eq!(
            fs::read(dir.join(at::SERVERS)).expect("servers unchanged"),
            servers_before
        );

        // Execute real rotation with --generate.
        let summary =
            run_local_rotation_at(&dir, &old_key, &new_key, &real_opts, &old_origin).expect("rotate succeeds");
        assert_eq!(summary.servers_count, 1);
        assert_eq!(summary.mfa_accounts_count, 1);
        assert_eq!(summary.live_trash_count, 1);

        // Verify master.key.bak holds old_key (0600) and master.key holds new_key (0600).
        let bak_path = dir.join("master.key.bak");
        assert_eq!(
            parse_master_key(&fs::read_to_string(&bak_path).expect("read bak")).expect("parse bak"),
            old_key
        );
        assert_eq!(
            parse_master_key(&fs::read_to_string(&key_path).expect("read new key")).expect("parse new key"),
            new_key
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&bak_path).expect("meta").permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(
                fs::metadata(&key_path).expect("meta").permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(
                fs::metadata(dir.join(at::SERVERS)).expect("meta").permissions().mode() & 0o777,
                0o600
            );
        }

        // Verify rotated servers open with new_key and fail with old_key.
        let raw_toml = fs::read_to_string(dir.join(at::SERVERS)).expect("read rotated toml");
        let parsed: RawServersToml = toml::from_str(&raw_toml).expect("parse rotated toml");
        assert_eq!(parsed.servers.len(), 1);
        for field in RedisServer::SECRET_FIELDS {
            let mut copy = parsed.servers[0].clone();
            let cipher = copy.secret_mut(field).and_then(|s| s.as_deref()).expect("cipher");
            assert!(decrypt_with_key(&old_key, cipher).is_err());
            assert_eq!(
                decrypt_with_key(&new_key, cipher).expect("decrypt rotated secret"),
                match field {
                    "password" => "redis-pw",
                    "sentinel_password" => "sent-pw",
                    "ssh_password" => "ssh-pw",
                    "ssh_key" => "ssh-pem",
                    "ssh_key_passphrase" => "ssh-pass",
                    "client_key" => "client-pem",
                    "client_key_passphrase" => "client-pass",
                    other => panic!("unexpected field {other}"),
                }
            );
        }

        // Verify rotated accounts MFA secrets open with new_key and fail with old_key.
        let rotated_accounts = read_accounts_file(&dir.join(at::ACCOUNTS)).expect("read rotated accounts");
        assert_eq!(rotated_accounts.accounts.len(), 1);
        let alice = &rotated_accounts.accounts[0];
        let active_cipher = alice.mfa_secret_sealed.as_deref().expect("active mfa cipher");
        let pending_cipher = alice.mfa_pending_sealed.as_deref().expect("pending mfa cipher");
        assert!(decrypt_with_key(&old_key, active_cipher).is_err());
        assert!(decrypt_with_key(&old_key, pending_cipher).is_err());
        assert_eq!(
            decrypt_with_key(&new_key, active_cipher).expect("decrypt rotated active mfa"),
            "JBSWY3DPEHPK3PXP"
        );
        assert_eq!(
            decrypt_with_key(&new_key, pending_cipher).expect("decrypt rotated pending mfa"),
            "KRSXG5CTMVRXEZLU"
        );

        // Verify rotated live trash payload opens with new_key and fails with old_key.
        let rotated_trash = LocalTrash::new(dir.join(at::TRASH));
        let (_meta, raw_dump) = rotated_trash.get("srv-1", &live_id).expect("live trash still live");
        assert!(decrypt_bytes_with_key(&old_key, &raw_dump).is_err());
        assert_eq!(
            decrypt_bytes_with_key(&new_key, &raw_dump).expect("decrypt rotated trash"),
            b"live-payload"
        );

        // Verify TrashBackend compatibility invariant (live list still works).
        let listed = tokio::runtime::Runtime::new()
            .expect("rt")
            .block_on(rotated_trash.list_live("srv-1".to_string(), cutoff_ms(now_ms())))
            .expect("list_live");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, live_id);

        fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn external_old_key_rejects_generate_and_missing_local_key_fails() {
        let dir = scratch_dir("missing");
        let env_none = ExternalKeyInputs::default();
        assert!(resolve_old_key(&None, &env_none, &dir).is_err());

        let env_err = resolve_new_key(
            &NewKeySource::Generate,
            &ResolvedOldOrigin::External("external command".to_string()),
        )
        .expect_err("generate with external old key must fail");
        assert!(env_err.to_string().contains("--generate"), "{env_err}");

        fs::remove_dir_all(&dir).expect("cleanup");
    }
}
