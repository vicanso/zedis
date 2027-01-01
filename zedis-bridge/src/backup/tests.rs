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

use super::archive::BackendKind;
use super::*;
use crate::accounts::{
    AccountOp, AccountRecord, InviteKind, InviteRecord, LocalAccounts, LocalSetup, Role, SignupRecord,
};
use crate::master_key::ExternalKeyFlags;
use crate::metrics::{self, LocalMetrics, now_ms as metrics_now_ms};
use crate::page_data::{KeyNote, LocalKeyNotes, LocalPageRows, LocalScripts, ScriptRecord};
use crate::sql::MASTER_KEY_CHECK_TEXT;
use crate::store::{AccountStore, SetupStore, local_paths as at};
use crate::trash::{LocalTrash, MAX_BYTES, MAX_ENTRIES, Meta, cutoff_ms, now_ms as trash_now_ms};
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use serde_json::value::RawValue;
use std::io::{Read, Write};
use std::sync::Once;
use uuid::Uuid;
use zedis_connection::string::{decrypt_bytes, encrypt_bytes};
use zedis_connection::{
    RedisServer, disable_keychain, install_crypto_provider, read_servers_file, seal_server_secrets,
};
use zedis_core::fs::override_config_dir;

struct ScratchDir(PathBuf);

impl ScratchDir {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("zedis-backup-{label}-{}", Uuid::new_v4().simple()));
        fs::create_dir_all(&dir).expect("create scratch dir");
        Self(dir)
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn init_crypto_once() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        let dir = std::env::temp_dir().join(format!("zedis-backup-cfg-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        override_config_dir(dir);
        install_crypto_provider();
        disable_keychain();
    });
}

fn prod_keys_always_present() -> KeyOps {
    init_crypto_once();
    KeyOps {
        local_key_exists: Box::new(|| true),
        encrypt_check: Box::new(|text| encrypt(text).map_err(|e| io::Error::other(e.to_string()))),
        decrypt_check: Box::new(|cipher| decrypt(cipher).map_err(|e| io::Error::other(e.to_string()))),
    }
}

fn prefix_keys(prefix: &'static str) -> KeyOps {
    KeyOps {
        local_key_exists: Box::new(|| true),
        encrypt_check: Box::new(move |text| Ok(format!("{prefix}{text}"))),
        decrypt_check: Box::new(move |cipher| {
            cipher
                .strip_prefix(prefix)
                .map(str::to_string)
                .ok_or_else(|| io::Error::other("wrong key"))
        }),
    }
}

async fn seed_local_dir(dir: &std::path::Path) -> (RedisServer, Meta, String) {
    init_crypto_once();
    let account = AccountRecord {
        name: "alice".to_string(),
        role: Role::Admin,
        password: Some("argon2-hash".to_string()),
        version: 3,
        ..AccountRecord::default()
    };
    let invite = InviteRecord {
        id: "inv-1".to_string(),
        code_sha256: "ab".repeat(32),
        kind: InviteKind::Register {
            role: Role::Full,
            servers: Some(vec!["prod-*".to_string()]),
            proxy: false,
        },
        expires_at: 4_000_000_000,
        created_by: "alice".to_string(),
        created_at: 100,
    };
    let signup = SignupRecord {
        id: "sig-1".to_string(),
        name: "bob".to_string(),
        password: "hash".to_string(),
        note: "please approve".to_string(),
        peer: Some("10.0.0.5".to_string()),
        requested_at: 200,
        expires_at: 4_000_000_000,
    };
    LocalAccounts::new(dir.join(at::ACCOUNTS))
        .apply(
            0,
            vec![
                AccountOp::PutAccount(account),
                AccountOp::PutInvite(invite),
                AccountOp::PutSignup(signup),
            ],
        )
        .await
        .expect("apply accounts")
        .expect("applied");

    let server = RedisServer {
        id: "srv-prod".to_string(),
        name: "prod".to_string(),
        host: "10.0.0.10".to_string(),
        port: 6379,
        password: Some("super-secret-redis-pw".to_string()),
        ..Default::default()
    };
    let mut sealed_server = server.clone();
    seal_server_secrets(&mut sealed_server).expect("seal server");
    #[derive(serde::Serialize)]
    struct ServersToml {
        servers: Vec<RedisServer>,
    }
    let toml_text = toml::to_string(&ServersToml {
        servers: vec![sealed_server],
    })
    .expect("toml");
    fs::write(dir.join(at::SERVERS), toml_text).expect("write servers");

    let script = ScriptRecord {
        id: "scr-1".to_string(),
        owner: Some("alice".to_string()),
        script: RawValue::from_string(r#"{"name":"cleanup","body":"return 1"}"#.to_string()).expect("raw"),
        updated_by: "alice".to_string(),
        updated_at: 300,
    };
    LocalScripts::new(dir.join(at::SCRIPTS)).put(script).expect("script");

    LocalPageRows::new(dir.join(at::PAGE_ROWS))
        .put(
            "alice",
            "favorites".to_string(),
            "srv-prod".to_string(),
            Some("[\"k1\"]".to_string()),
        )
        .expect("page row");

    let note = KeyNote {
        tag: Some("hot".to_string()),
        note: "primary cache key".to_string(),
        by: "alice".to_string(),
        at: 400,
    };
    LocalKeyNotes::new(dir.join(at::KEY_NOTES))
        .put("srv-prod", "user:42".to_string(), Some(note))
        .expect("note");

    let bin = LocalTrash::new(dir.join(at::TRASH));
    let deleted_at = trash_now_ms();
    let sealed_payload = encrypt_bytes(b"dump-bytes").expect("seal payload");
    let meta = Meta {
        id: "tr-1".to_string(),
        key: "user:99".to_string(),
        db: 0,
        pttl_ms: 5_000,
        deleted_at_ms: deleted_at,
        deleted_by: "alice".to_string(),
        size: 10,
        sealed: true,
    };
    bin.write_sealed(
        "srv-prod",
        &meta,
        &sealed_payload,
        cutoff_ms(deleted_at),
        MAX_ENTRIES,
        MAX_BYTES,
    )
    .expect("trash");

    let ts = metrics_now_ms();
    let minute = ts.div_euclid(metrics::INTERVAL_MS);
    LocalMetrics::new(dir.join(at::METRICS))
        .write_sample_if_new("srv-prod", minute, ts, r#"{"ops":123}"#)
        .expect("metric");

    let token = "setup-secret-token".to_string();
    LocalSetup::new(dir.join(at::SETUP_TOKEN))
        .put(token.clone())
        .await
        .expect("setup token");

    fs::write(
        dir.join("audit.log"),
        "{\"ts\":\"2026-10-18T07:14:58.219Z\",\"account\":\"alice\",\"event\":\"login\"}\n\
         {\"ts\":\"2026-10-18T07:15:00.000Z\",\"account\":\"alice\",\"event\":\"logout\"}\n",
    )
    .expect("audit");

    (server, meta, token)
}

#[test]
fn cli_parses_backup_and_restore_flags_and_errors() {
    let args = |items: &[&str]| items.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();

    assert_eq!(parse_backup_args(args(&["--help"]), None), Ok(BackupAction::Help));
    assert_eq!(parse_restore_args(args(&["-h"]), None), Ok(RestoreAction::Help));

    assert_eq!(
        parse_backup_args(
            args(&["--output", "/tmp/b.gz", "--no-audit", "--master-key-file", "/tmp/k"]),
            Some("postgres://db/zedis")
        ),
        Ok(BackupAction::Run(BackupOptions {
            output: PathBuf::from("/tmp/b.gz"),
            store_url: Some("postgres://db/zedis".to_string()),
            include_audit: false,
            master_key: ExternalKeyFlags {
                file: Some("/tmp/k".to_string()),
                command: None,
            },
        }))
    );
    assert_eq!(
        parse_backup_args(args(&["--output=/tmp/b.gz", "--store=redis://127.0.0.1:6379"]), None),
        Ok(BackupAction::Run(BackupOptions {
            output: PathBuf::from("/tmp/b.gz"),
            store_url: Some("redis://127.0.0.1:6379".to_string()),
            include_audit: true,
            master_key: ExternalKeyFlags::default(),
        }))
    );
    assert_eq!(
        parse_backup_args(args(&["--output", "/tmp/local.gz"]), Some("  ")),
        Ok(BackupAction::Run(BackupOptions {
            output: PathBuf::from("/tmp/local.gz"),
            store_url: None,
            include_audit: true,
            master_key: ExternalKeyFlags::default(),
        }))
    );

    assert_eq!(
        parse_restore_args(
            args(&["--input=/tmp/b.gz", "--force", "--master-key-command=vault read k"]),
            Some("mysql://db/zedis")
        ),
        Ok(RestoreAction::Run(RestoreOptions {
            input: PathBuf::from("/tmp/b.gz"),
            store_url: Some("mysql://db/zedis".to_string()),
            force: true,
            master_key: ExternalKeyFlags {
                file: None,
                command: Some("vault read k".to_string()),
            },
        }))
    );

    assert!(parse_backup_args(args(&[]), None).is_err());
    assert!(parse_backup_args(args(&["--output="]), None).is_err());
    assert!(parse_backup_args(args(&["--output", "/tmp/a.gz", "--bogus"]), None).is_err());
    assert!(parse_restore_args(args(&[]), None).is_err());
    assert!(parse_restore_args(args(&["--input"]), None).is_err());
    assert!(parse_restore_args(args(&["--input", "/tmp/a.gz", "--bogus"]), None).is_err());
}

async fn assert_restored_local_dir(
    dst: &std::path::Path,
    expected_server: &RedisServer,
    expected_meta: &Meta,
    expected_token: &str,
) {
    let restored_accounts = LocalAccounts::new(dst.join(at::ACCOUNTS))
        .load()
        .await
        .expect("accounts");
    assert_eq!(restored_accounts.accounts.len(), 1);
    assert_eq!(restored_accounts.accounts[0].name, "alice");
    assert_eq!(restored_accounts.invites.len(), 1);
    assert_eq!(restored_accounts.signups.len(), 1);

    let restored_servers = read_servers_file(&dst.join(at::SERVERS)).expect("servers");
    assert_eq!(restored_servers, vec![expected_server.clone()]);
    assert_eq!(
        LocalScripts::new(dst.join(at::SCRIPTS)).list().expect("scripts").len(),
        1
    );
    assert_eq!(
        LocalPageRows::new(dst.join(at::PAGE_ROWS)).read("alice").expect("rows")["favorites"]["srv-prod"],
        "[\"k1\"]"
    );
    assert_eq!(
        LocalKeyNotes::new(dst.join(at::KEY_NOTES))
            .list("srv-prod")
            .expect("notes")["user:42"]
            .note,
        "primary cache key"
    );

    let trash_bin = LocalTrash::new(dst.join(at::TRASH));
    assert_eq!(trash_bin.list("srv-prod"), vec![expected_meta.clone()]);
    let (_, raw_trash) = trash_bin.get("srv-prod", &expected_meta.id).expect("trash entry");
    assert_eq!(decrypt_bytes(&raw_trash).expect("decrypt trash"), b"dump-bytes");

    assert_eq!(LocalMetrics::new(dst.join(at::METRICS)).history("srv-prod").len(), 1);
    assert_eq!(
        LocalSetup::new(dst.join(at::SETUP_TOKEN)).shown().await.expect("setup"),
        Some(expected_token.to_string())
    );
    assert_eq!(
        fs::read_to_string(dst.join("audit.log"))
            .expect("audit")
            .lines()
            .count(),
        2
    );
}

#[tokio::test]
async fn full_backup_restore_round_trip() {
    let src = ScratchDir::new("src");
    let dst = ScratchDir::new("dst");
    let out = ScratchDir::new("out");
    let (expected_server, expected_meta, expected_token) = seed_local_dir(&src.0).await;

    let keys = prod_keys_always_present();
    let src_store = LocalBackupStore::new(src.0.clone(), Some(src.0.join("audit.log")));
    let archive_path = out.0.join("full.json.gz");

    let manifest = create_backup_with(
        &src_store,
        &BackupOptions {
            output: archive_path.clone(),
            store_url: None,
            include_audit: true,
            master_key: ExternalKeyFlags::default(),
        },
        &keys,
    )
    .await
    .expect("backup");

    assert_eq!(manifest.format_version, 1);
    assert_eq!(manifest.source_backend, BackendKind::Local);
    assert_eq!(manifest.counts.accounts, 1);
    assert_eq!(manifest.counts.invites, 1);
    assert_eq!(manifest.counts.signups, 1);
    assert_eq!(manifest.counts.servers, 1);
    assert_eq!(manifest.counts.scripts, 1);
    assert_eq!(manifest.counts.page_rows, 1);
    assert_eq!(manifest.counts.key_notes, 1);
    assert_eq!(manifest.counts.trash, 1);
    assert_eq!(manifest.counts.metrics, 1);
    assert_eq!(manifest.counts.audit, 2);
    assert!(manifest.counts.setup_token);
    assert_ne!(manifest.master_key_check, MASTER_KEY_CHECK_TEXT);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&archive_path).expect("meta").permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    // Verify secrets are sealed inside the archive bytes (not plaintext).
    let raw_gz = fs::read(&archive_path).expect("read archive");
    let mut plain = Vec::new();
    GzDecoder::new(raw_gz.as_slice())
        .read_to_end(&mut plain)
        .expect("gunzip");
    let plain_str = String::from_utf8(plain).expect("utf8");
    assert!(!plain_str.contains("super-secret-redis-pw"));

    let dst_store = LocalBackupStore::new(dst.0.clone(), Some(dst.0.join("audit.log")));
    let (restored_manifest, warnings) = restore_backup_with(
        &dst_store,
        &RestoreOptions {
            input: archive_path,
            store_url: None,
            force: false,
            master_key: ExternalKeyFlags::default(),
        },
        &keys,
    )
    .await
    .expect("restore");
    assert!(warnings.is_empty());
    assert_eq!(restored_manifest, manifest);
    assert_restored_local_dir(&dst.0, &expected_server, &expected_meta, &expected_token).await;
}

#[tokio::test]
async fn backup_no_audit_omits_audit_entries() {
    let src = ScratchDir::new("src-no-audit");
    let dst = ScratchDir::new("dst-no-audit");
    let out = ScratchDir::new("out-no-audit");
    seed_local_dir(&src.0).await;

    let keys = prod_keys_always_present();
    let src_store = LocalBackupStore::new(src.0.clone(), Some(src.0.join("audit.log")));
    let no_audit_path = out.0.join("no-audit.json.gz");
    let no_audit_manifest = create_backup_with(
        &src_store,
        &BackupOptions {
            output: no_audit_path.clone(),
            store_url: None,
            include_audit: false,
            master_key: ExternalKeyFlags::default(),
        },
        &keys,
    )
    .await
    .expect("no-audit backup");
    assert_eq!(no_audit_manifest.counts.audit, 0);

    let dst_store = LocalBackupStore::new(dst.0.clone(), Some(dst.0.join("audit.log")));
    restore_backup_with(
        &dst_store,
        &RestoreOptions {
            input: no_audit_path,
            store_url: None,
            force: false,
            master_key: ExternalKeyFlags::default(),
        },
        &keys,
    )
    .await
    .expect("restore no-audit");
    assert!(!dst.0.join("audit.log").exists());
    assert_eq!(
        LocalAccounts::new(dst.0.join(at::ACCOUNTS))
            .load()
            .await
            .expect("accounts")
            .accounts
            .len(),
        1
    );
}

#[tokio::test]
async fn tampered_payload_or_sha256_rejected_without_mutating_target() {
    let src = ScratchDir::new("tamper-src");
    let dst = ScratchDir::new("tamper-dst");
    let out = ScratchDir::new("tamper-out");
    seed_local_dir(&src.0).await;

    let keys = prod_keys_always_present();
    let src_store = LocalBackupStore::new(src.0.clone(), Some(src.0.join("audit.log")));
    let archive_path = out.0.join("backup.json.gz");
    create_backup_with(
        &src_store,
        &BackupOptions {
            output: archive_path.clone(),
            store_url: None,
            include_audit: true,
            master_key: ExternalKeyFlags::default(),
        },
        &keys,
    )
    .await
    .expect("backup");

    // Pre-populate target with marker account; verify even --force leaves it untouched.
    LocalAccounts::new(dst.0.join(at::ACCOUNTS))
        .apply(
            0,
            vec![AccountOp::PutAccount(AccountRecord {
                name: "keep-me".to_string(),
                role: Role::Admin,
                ..AccountRecord::default()
            })],
        )
        .await
        .expect("seed target");

    // Mutate payload JSON inside gzip archive while keeping old SHA-256 in manifest.
    let raw_gz = fs::read(&archive_path).expect("read");
    let mut json_bytes = Vec::new();
    GzDecoder::new(raw_gz.as_slice())
        .read_to_end(&mut json_bytes)
        .expect("gunzip");
    let tampered = String::from_utf8(json_bytes)
        .expect("utf8")
        .replace("\"alice\"", "\"mallory\"");
    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(tampered.as_bytes()).expect("gzip");
    let tampered_path = out.0.join("tampered.json.gz");
    fs::write(&tampered_path, enc.finish().expect("finish")).expect("write tampered");

    let dst_store = LocalBackupStore::new(dst.0.clone(), Some(dst.0.join("audit.log")));
    let err = restore_backup_with(
        &dst_store,
        &RestoreOptions {
            input: tampered_path,
            store_url: None,
            force: true,
            master_key: ExternalKeyFlags::default(),
        },
        &keys,
    )
    .await
    .expect_err("tampered payload must fail");
    assert!(err.to_string().contains("SHA-256"), "{err}");

    let preserved = LocalAccounts::new(dst.0.join(at::ACCOUNTS)).load().await.expect("load");
    assert_eq!(preserved.accounts.len(), 1);
    assert_eq!(preserved.accounts[0].name, "keep-me");
}

#[tokio::test]
async fn wrong_master_key_rejected_before_mutating_target() {
    let src = ScratchDir::new("key-src");
    let dst = ScratchDir::new("key-dst");
    let out = ScratchDir::new("key-out");
    seed_local_dir(&src.0).await;

    let keys_a = prefix_keys("key-a:");
    let keys_b = prefix_keys("key-b:");

    let src_store = LocalBackupStore::new(src.0.clone(), Some(src.0.join("audit.log")));
    let archive_path = out.0.join("key-a.json.gz");
    create_backup_with(
        &src_store,
        &BackupOptions {
            output: archive_path.clone(),
            store_url: None,
            include_audit: true,
            master_key: ExternalKeyFlags::default(),
        },
        &keys_a,
    )
    .await
    .expect("backup");

    LocalAccounts::new(dst.0.join(at::ACCOUNTS))
        .apply(
            0,
            vec![AccountOp::PutAccount(AccountRecord {
                name: "existing".to_string(),
                role: Role::Admin,
                ..AccountRecord::default()
            })],
        )
        .await
        .expect("seed");

    let dst_store = LocalBackupStore::new(dst.0.clone(), Some(dst.0.join("audit.log")));
    let err = restore_backup_with(
        &dst_store,
        &RestoreOptions {
            input: archive_path,
            store_url: None,
            force: true,
            master_key: ExternalKeyFlags::default(),
        },
        &keys_b,
    )
    .await
    .expect_err("wrong master.key must be rejected");
    assert!(err.to_string().contains("master.key"), "{err}");

    let still = LocalAccounts::new(dst.0.join(at::ACCOUNTS)).load().await.expect("load");
    assert_eq!(still.accounts[0].name, "existing");
}

#[tokio::test]
async fn non_empty_target_refused_without_force_and_replaced_with_force() {
    let src = ScratchDir::new("force-src");
    let dst = ScratchDir::new("force-dst");
    let out = ScratchDir::new("force-out");
    seed_local_dir(&src.0).await;

    let keys = prod_keys_always_present();
    let src_store = LocalBackupStore::new(src.0.clone(), Some(src.0.join("audit.log")));
    let archive_path = out.0.join("force.json.gz");
    create_backup_with(
        &src_store,
        &BackupOptions {
            output: archive_path.clone(),
            store_url: None,
            include_audit: true,
            master_key: ExternalKeyFlags::default(),
        },
        &keys,
    )
    .await
    .expect("backup");

    // Populate destination with stale state that should be replaced on --force.
    LocalAccounts::new(dst.0.join(at::ACCOUNTS))
        .apply(
            0,
            vec![AccountOp::PutAccount(AccountRecord {
                name: "stale-user".to_string(),
                role: Role::Full,
                ..AccountRecord::default()
            })],
        )
        .await
        .expect("seed");
    LocalPageRows::new(dst.0.join(at::PAGE_ROWS))
        .put(
            "stale-user",
            "favorites".to_string(),
            "k".to_string(),
            Some("[]".to_string()),
        )
        .expect("stale row");

    let dst_store = LocalBackupStore::new(dst.0.clone(), Some(dst.0.join("audit.log")));
    let err = restore_backup_with(
        &dst_store,
        &RestoreOptions {
            input: archive_path.clone(),
            store_url: None,
            force: false,
            master_key: ExternalKeyFlags::default(),
        },
        &keys,
    )
    .await
    .expect_err("non-empty target must fail without --force");
    assert!(err.to_string().contains("--force"), "{err}");

    let still = LocalAccounts::new(dst.0.join(at::ACCOUNTS)).load().await.expect("load");
    assert_eq!(still.accounts.len(), 1);
    assert_eq!(still.accounts[0].name, "stale-user");

    // Now restore with --force: stale user and rows are cleanly replaced.
    restore_backup_with(
        &dst_store,
        &RestoreOptions {
            input: archive_path,
            store_url: None,
            force: true,
            master_key: ExternalKeyFlags::default(),
        },
        &keys,
    )
    .await
    .expect("restore with --force");

    let replaced = LocalAccounts::new(dst.0.join(at::ACCOUNTS)).load().await.expect("load");
    assert_eq!(replaced.accounts.len(), 1);
    assert_eq!(replaced.accounts[0].name, "alice");
    assert!(
        LocalPageRows::new(dst.0.join(at::PAGE_ROWS))
            .read("stale-user")
            .expect("stale rows")
            .is_empty()
    );
}
