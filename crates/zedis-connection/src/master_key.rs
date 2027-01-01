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

//! Machine-local master key for [`crate::string::encrypt`] / `decrypt`.
//!
//! The old build baked a single 256-bit key into the binary, so every install
//! shared it — and, this being an open-source build, anyone could extract it
//! and decrypt any user's `redis-servers.toml`. Instead each machine now keeps
//! its own random key, resolved once per process:
//!
//! 1. **OS keychain** via `keyring` — macOS Keychain / Windows Credential
//!    Manager. The preferred store. Skipped for `RUST_ENV=dev` runs, whose
//!    unsigned binary would otherwise make macOS re-prompt on every rebuild;
//!    those use the key file (2) in the isolated `…/dev` config dir instead.
//! 2. **`master.key` file** (`0600`) in the config dir — the fallback when no
//!    keychain is reachable (headless Linux, CI, containers). It is also the
//!    only store on Linux: we deliberately don't pull the Secret Service /
//!    zbus stack there, and the session keyutils backend isn't reboot-durable,
//!    so a per-user `0600` file is both leaner and safer against key loss.
//! 3. The **legacy embedded key** — last resort if even the file can't be
//!    written, so encryption never hard-fails.
//!
//! `decrypt` tries the resolved key first, then [`LEGACY_MASTER_KEY`], so data
//! written by older builds still opens; re-saving a server / API key rewrites
//! it under the current key (lazy migration — no bulk rewrite on upgrade).

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

/// The key baked into every build before the keychain migration. Retained
/// solely as a decryption fallback for configs those builds wrote.
pub(crate) const LEGACY_MASTER_KEY: [u8; 32] = *b"9dFVxjgeQTPfOXCoDdjpgMOlPhy2HE9E";

/// Resolved once, then cached for the process lifetime — the keychain / file
/// lookup is a syscall we don't want on every `encrypt` / `decrypt`.
static RESOLVED_KEY: OnceLock<[u8; 32]> = OnceLock::new();

/// Set to `true` when [`set_master_key`] installs an explicit external key.
static EXPLICIT_KEY_INSTALLED: AtomicBool = AtomicBool::new(false);

/// Parse a 256-bit master key encoded as 32-byte standard Base64 (trimmed) or
/// 64 ASCII hexadecimal characters. Rejects empty inputs, wrong lengths, and
/// malformed encodings without echoing the input value in error messages.
pub fn parse_master_key(raw: &str) -> Result<[u8; 32], String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("master key is empty".to_string());
    }
    if trimmed.len() == 64 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return decode_hex_key(trimmed);
    }
    let bytes = BASE64
        .decode(trimmed)
        .map_err(|_| "invalid master key encoding (expected 32-byte Base64 or 64-char hex)".to_string())?;
    let len = bytes.len();
    bytes
        .try_into()
        .map_err(|_| format!("invalid master key length: expected 32 bytes, got {len}"))
}

fn hex_nibble(b: u8) -> Result<u8, String> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err("invalid hex character in master key".to_string()),
    }
}

fn decode_hex_key(hex: &str) -> Result<[u8; 32], String> {
    let raw = hex.as_bytes();
    if raw.len() != 64 {
        return Err(format!(
            "invalid hex master key length: expected 64 characters, got {}",
            raw.len()
        ));
    }
    let mut out = [0u8; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        let hi = hex_nibble(raw[i * 2])?;
        let lo = hex_nibble(raw[i * 2 + 1])?;
        *slot = (hi << 4) | lo;
    }
    Ok(out)
}

/// Encode a 256-bit master key in standard Base64 matching `master.key`.
pub fn encode_master_key(key: &[u8; 32]) -> String {
    BASE64.encode(key)
}

/// Generate a fresh 256-bit master key using the OS/system RNG.
pub fn generate_master_key() -> [u8; 32] {
    use rand::RngExt;
    rand::rng().random()
}

fn install_master_key_into(slot: &OnceLock<[u8; 32]>, key: [u8; 32]) -> Result<(), String> {
    slot.set(key).map_err(|_| {
        "master key has already been resolved for this process and cannot be replaced".to_string()
    })
}

/// Install an explicit 256-bit master key for this process before the first
/// `encrypt` / `decrypt` call. Returns an error if the key has already been
/// resolved.
pub fn set_master_key(key: [u8; 32]) -> Result<(), String> {
    install_master_key_into(&RESOLVED_KEY, key)?;
    EXPLICIT_KEY_INSTALLED.store(true, Ordering::Release);
    Ok(())
}

/// Whether an explicit master key was installed via [`set_master_key`].
pub fn has_explicit_master_key() -> bool {
    EXPLICIT_KEY_INSTALLED.load(Ordering::Acquire)
}

/// The machine-local master key.
pub(crate) fn master_key() -> &'static [u8; 32] {
    RESOLVED_KEY.get_or_init(resolve_master_key)
}

/// Set by [`disable_keychain`]: resolve from the key file, never the keychain.
static KEYCHAIN_DISABLED: AtomicBool = AtomicBool::new(false);

/// Never consult the OS keychain for the master key: use the `0600`
/// `master.key` file in the config directory, the store Linux always uses.
///
/// For a process with no user session to answer a prompt — the HTTP bridge.
/// A server has no keychain worth the name, and on macOS an unsigned or
/// freshly rebuilt binary is re-prompted for keychain access on every start,
/// so a service that reached for it would either hang on a dialog nobody
/// sees or ask for the login password each time it restarts (ADR 9).
///
/// Call it before the first `encrypt` / `decrypt`: the key is resolved once
/// per process and cached, so a call after that changes nothing and is
/// logged. A server list the desktop app wrote under its keychain key does
/// not open under this one; re-saving an entry through the bridge rewrites
/// its secrets under the file key.
pub fn disable_keychain() {
    KEYCHAIN_DISABLED.store(true, Ordering::Relaxed);
    if RESOLVED_KEY.get().is_some() {
        tracing::warn!("disable_keychain() after the master key was resolved: the keychain may already have been read");
    }
}

/// Tests must never reach the real keychain or config dir — use a fixed key so
/// round-trips are deterministic and hermetic. Distinct from
/// [`LEGACY_MASTER_KEY`] so the legacy fallback path is exercised.
#[cfg(test)]
fn resolve_master_key() -> [u8; 32] {
    *b"zedis-test-master-key-0123456789"
}

#[cfg(not(test))]
fn resolve_master_key() -> [u8; 32] {
    real::resolve()
}

/// Real key resolution (keychain → `0600` file → legacy). Confined to a
/// `cfg(not(test))` module so none of it is dead code in the test build, where
/// [`resolve_master_key`] returns a fixed key instead.
#[cfg(not(test))]
mod real {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    use super::KEYCHAIN_DISABLED;
    use super::{LEGACY_MASTER_KEY, encode_master_key, generate_master_key, parse_master_key};
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    use std::sync::atomic::Ordering;
    use tracing::warn;

    /// Base name of the fallback key file inside the config dir.
    const KEY_FILE_NAME: &str = "master.key";

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    const KEYRING_SERVICE: &str = "com.bigtree.zedis";
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    const KEYRING_ACCOUNT: &str = "config-master-key";

    pub(super) fn resolve() -> [u8; 32] {
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        {
            // Skip the OS keychain and fall through to the key file when any of:
            //  - the config dir is isolated (unit tests via `override_config_dir`,
            //    CI smoke runs via `ZEDIS_CONFIG_DIR`) — `config_dir_override`
            //    covers both;
            //  - this is a development run (`RUST_ENV=dev`): the dev binary is
            //    unsigned / ad-hoc-signed, so macOS re-prompts for keychain
            //    access on every rebuild. Dev already keeps everything under an
            //    isolated `…/dev` config dir, so the key file lands there too;
            //  - the process opted out (`disable_keychain`): the HTTP bridge,
            //    which has no session to answer a keychain prompt in.
            let keychain_disabled = KEYCHAIN_DISABLED.load(Ordering::Relaxed);
            if zedis_core::fs::config_dir_override().is_none()
                && !zedis_core::env::is_development()
                && !keychain_disabled
            {
                match keyring_key() {
                    Ok(key) => return key,
                    Err(e) => warn!(error = %e, "keychain unavailable; falling back to key file"),
                }
            }
        }
        match file_key() {
            Ok(key) => return key,
            Err(e) => warn!(error = %e, "key file unavailable; falling back to embedded legacy key"),
        }
        LEGACY_MASTER_KEY
    }

    /// Decode a stored base64/hex key, rejecting anything that isn't exactly 32 bytes.
    fn decode_key(raw: &str) -> Option<[u8; 32]> {
        parse_master_key(raw).ok()
    }

    /// Read the key from the OS keychain, creating (and storing) one on first run.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    fn keyring_key() -> Result<[u8; 32], keyring::Error> {
        let entry = keyring::Entry::new(KEYRING_SERVICE, KEYRING_ACCOUNT)?;
        match entry.get_password() {
            Ok(stored) => {
                if let Some(key) = decode_key(&stored) {
                    return Ok(key);
                }
                // Corrupt entry: overwrite with a fresh key. Whatever it once
                // protected is unrecoverable regardless (the key is unreadable),
                // and `decrypt` still tries the legacy key for old data.
                let key = generate_master_key();
                entry.set_password(&encode_master_key(&key))?;
                Ok(key)
            }
            Err(keyring::Error::NoEntry) => {
                let key = generate_master_key();
                entry.set_password(&encode_master_key(&key))?;
                Ok(key)
            }
            Err(e) => Err(e),
        }
    }

    /// Read the key from the `0600` fallback file, creating one on first run.
    fn file_key() -> std::io::Result<[u8; 32]> {
        let path = zedis_core::fs::get_or_create_config_dir()?.join(KEY_FILE_NAME);
        if let Ok(stored) = std::fs::read_to_string(&path)
            && let Some(key) = decode_key(&stored)
        {
            return Ok(key);
        }
        let key = generate_master_key();
        write_key_file(&path, &key)?;
        Ok(key)
    }

    /// Write the base64 key with owner-only permissions where the platform allows.
    fn write_key_file(path: &std::path::Path, key: &[u8; 32]) -> std::io::Result<()> {
        let encoded = encode_master_key(key);
        #[cfg(unix)]
        {
            use std::io::Write as _;
            use std::os::unix::fs::OpenOptionsExt as _;
            // `mode` applies on create; truncate keeps it `0600` on rewrite too.
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(path)?;
            f.write_all(encoded.as_bytes())
        }
        #[cfg(not(unix))]
        {
            // Windows: no portable `0600`. The config dir already sits under the
            // per-user profile, so its inherited ACL restricts it to the user.
            std::fs::write(path, encoded.as_bytes())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabling_the_keychain_is_recorded_for_the_resolver() {
        assert!(!KEYCHAIN_DISABLED.load(Ordering::Relaxed));
        disable_keychain();
        assert!(KEYCHAIN_DISABLED.load(Ordering::Relaxed));
    }

    #[test]
    fn parses_base64_and_hex_master_keys_and_rejects_invalid_inputs() {
        let key = [0x4bu8; 32];
        let b64 = encode_master_key(&key);
        assert_eq!(parse_master_key(&b64), Ok(key));
        assert_eq!(parse_master_key(&format!("  {b64}\n")), Ok(key));

        let hex_lower = "4b".repeat(32);
        let hex_upper = "4B".repeat(32);
        assert_eq!(parse_master_key(&hex_lower), Ok(key));
        assert_eq!(parse_master_key(&format!(" {hex_upper}\r\n")), Ok(key));

        assert!(parse_master_key("").is_err());
        assert!(parse_master_key("   \n").is_err());
        assert!(parse_master_key(&encode_master_key(&[1u8; 32])[..16]).is_err());
        assert!(parse_master_key("4b".repeat(31).as_str()).is_err());
        assert!(parse_master_key("4b".repeat(33).as_str()).is_err());
        assert!(parse_master_key(&format!("{}zz", "4b".repeat(31))).is_err());
        let short_b64 = BASE64.encode([9u8; 16]);
        assert!(parse_master_key(&short_b64).is_err());
        let long_b64 = BASE64.encode([9u8; 48]);
        assert!(parse_master_key(&long_b64).is_err());
    }

    #[test]
    fn install_master_key_into_sets_once_and_rejects_reinstall() {
        let slot = OnceLock::new();
        let first = [1u8; 32];
        let second = [2u8; 32];
        assert_eq!(install_master_key_into(&slot, first), Ok(()));
        assert_eq!(slot.get(), Some(&first));
        let err = install_master_key_into(&slot, second).expect_err("reinstall must fail");
        assert!(err.contains("already been resolved"), "{err}");
        assert_eq!(slot.get(), Some(&first));
    }
}
