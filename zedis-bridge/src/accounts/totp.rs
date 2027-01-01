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

//! TOTP two-factor enrollment, verification, recovery-code consumption, and
//! master-key re-sealing on [`Accounts`].

use super::*;
use crate::totp::{
    base32_decode, base32_encode, find_matching_recovery_code, generate_recovery_codes, generate_secret, otpauth_uri,
    verify_totp_step,
};
use zedis_connection::BridgeMfaSetup;
use zedis_connection::string::{decrypt, decrypt_with_key, encrypt, encrypt_with_key};

fn decrypt_secret_bytes(sealed: &str) -> Result<Vec<u8>, AccountError> {
    let plain = decrypt(sealed).map_err(|e| AccountError::Store(io::Error::other(e.to_string())))?;
    base32_decode(&plain).map_err(|e| AccountError::Store(io::Error::other(e.to_string())))
}

/// Re-seals `mfa_secret_sealed` and `mfa_pending_sealed` from `old_key` to
/// `new_key`, returning `true` when the record holds any MFA ciphertext.
pub(crate) fn reencrypt_account_mfa(
    record: &mut AccountRecord,
    old_key: &[u8; 32],
    new_key: &[u8; 32],
) -> io::Result<bool> {
    let map_err = |e: Box<dyn std::error::Error>| io::Error::new(io::ErrorKind::PermissionDenied, e.to_string());
    let mut rotated = false;
    if let Some(cipher) = record.mfa_secret_sealed.as_deref() {
        let plain = decrypt_with_key(old_key, cipher).map_err(|e| map_err(Box::new(e)))?;
        record.mfa_secret_sealed = Some(encrypt_with_key(new_key, &plain).map_err(|e| map_err(Box::new(e)))?);
        rotated = true;
    }
    if let Some(cipher) = record.mfa_pending_sealed.as_deref() {
        let plain = decrypt_with_key(old_key, cipher).map_err(|e| map_err(Box::new(e)))?;
        record.mfa_pending_sealed = Some(encrypt_with_key(new_key, &plain).map_err(|e| map_err(Box::new(e)))?);
        rotated = true;
    }
    Ok(rotated)
}

impl Accounts {
    /// Whether `name` currently requires a TOTP / recovery second factor.
    pub fn has_mfa(&self, name: &str) -> bool {
        self.read()
            .live(name)
            .is_some_and(|e| e.record.mfa_secret_sealed.is_some())
    }

    /// Generate and store a pending sealed TOTP secret for `name` without activating it yet.
    pub async fn setup_mfa(&self, name: &str) -> Result<BridgeMfaSetup, AccountError> {
        let secret = generate_secret();
        let secret_b32 = base32_encode(&secret);
        let otpauth_uri = otpauth_uri(name, &secret_b32);
        let sealed = encrypt(&secret_b32).map_err(|e| AccountError::Store(io::Error::other(e.to_string())))?;

        self.change(|state| {
            let entry = state.live(name).ok_or(AccountError::NotFound)?;
            if entry.record.mfa_secret_sealed.is_some() {
                return Err(AccountError::MfaAlreadyEnabled);
            }
            let mut record = entry.record.clone();
            record.mfa_pending_sealed = Some(sealed.clone());
            Ok((
                vec![AccountOp::PutAccount(record)],
                BridgeMfaSetup {
                    secret: secret_b32.clone(),
                    otpauth_uri: otpauth_uri.clone(),
                },
            ))
        })
        .await
    }

    /// Verify `code` against `name`'s pending secret, activate MFA, and return
    /// 8 one-time recovery codes (`xxxx-xxxx`). Preserves `record.version` so
    /// the caller's active browser session stays signed in while copying codes.
    pub async fn enable_mfa(&self, name: &str, code: &str) -> Result<Vec<String>, AccountError> {
        self.enable_mfa_at(name, code, now_secs()).await
    }

    pub(crate) async fn enable_mfa_at(
        &self,
        name: &str,
        code: &str,
        unix_secs: u64,
    ) -> Result<Vec<String>, AccountError> {
        let code = code.to_string();
        self.change(|state| {
            let entry = state.live(name).ok_or(AccountError::NotFound)?;
            if entry.record.mfa_secret_sealed.is_some() {
                return Err(AccountError::MfaAlreadyEnabled);
            }
            let Some(pending_sealed) = entry.record.mfa_pending_sealed.clone() else {
                return Err(AccountError::MfaNotPending);
            };
            let raw_secret = decrypt_secret_bytes(&pending_sealed)?;
            let Some(matched_step) = verify_totp_step(&raw_secret, &code, unix_secs, None) else {
                return Err(AccountError::MfaCodeInvalid);
            };
            let (recovery_codes, recovery_hashes) = generate_recovery_codes();
            let mut record = entry.record.clone();
            record.mfa_secret_sealed = Some(pending_sealed);
            record.mfa_pending_sealed = None;
            record.mfa_recovery_hashes = recovery_hashes;
            record.mfa_last_step = Some(matched_step);
            Ok((vec![AccountOp::PutAccount(record)], recovery_codes))
        })
        .await
    }

    /// Verify a TOTP or single-use recovery code during login / HTTP Basic.
    /// Consumes a matched recovery code or advances `mfa_last_step` to block replays.
    pub async fn verify_mfa_code(&self, name: &str, code: &str) -> Result<bool, AccountError> {
        self.verify_mfa_code_at(name, code, now_secs()).await
    }

    pub(crate) async fn verify_mfa_code_at(
        &self,
        name: &str,
        code: &str,
        unix_secs: u64,
    ) -> Result<bool, AccountError> {
        let code = code.to_string();
        self.change(|state| {
            let Some(entry) = state.live(name) else {
                return Ok((Vec::new(), false));
            };
            let Some(sealed) = entry.record.mfa_secret_sealed.as_deref() else {
                return Ok((Vec::new(), true));
            };
            let raw_secret = decrypt_secret_bytes(sealed)?;
            if let Some(step) = verify_totp_step(&raw_secret, &code, unix_secs, entry.record.mfa_last_step) {
                let mut record = entry.record.clone();
                record.mfa_last_step = Some(step);
                return Ok((vec![AccountOp::PutAccount(record)], true));
            }
            if let Some(idx) = find_matching_recovery_code(&entry.record.mfa_recovery_hashes, &code) {
                let mut record = entry.record.clone();
                record.mfa_recovery_hashes.remove(idx);
                return Ok((vec![AccountOp::PutAccount(record)], true));
            }
            Ok((Vec::new(), false))
        })
        .await
    }

    /// Disable MFA for `name` after verifying a live TOTP or recovery code.
    /// Bumps `record.version` to invalidate other existing sessions.
    pub async fn disable_mfa(&self, name: &str, code: &str) -> Result<(), AccountError> {
        self.disable_mfa_at(name, code, now_secs()).await
    }

    pub(crate) async fn disable_mfa_at(&self, name: &str, code: &str, unix_secs: u64) -> Result<(), AccountError> {
        let code = code.to_string();
        self.change(|state| {
            let entry = state.live(name).ok_or(AccountError::NotFound)?;
            let Some(sealed) = entry.record.mfa_secret_sealed.as_deref() else {
                return Err(AccountError::MfaNotEnabled);
            };
            let raw_secret = decrypt_secret_bytes(sealed)?;
            let valid = verify_totp_step(&raw_secret, &code, unix_secs, entry.record.mfa_last_step).is_some()
                || find_matching_recovery_code(&entry.record.mfa_recovery_hashes, &code).is_some();
            if !valid {
                return Err(AccountError::MfaCodeInvalid);
            }
            let mut record = entry.record.clone();
            record.mfa_secret_sealed = None;
            record.mfa_pending_sealed = None;
            record.mfa_recovery_hashes.clear();
            record.mfa_last_step = None;
            record.version += 1;
            Ok((vec![AccountOp::PutAccount(record)], ()))
        })
        .await
    }

    /// Clear `name`'s MFA state as an administrator (e.g., lost authenticator device)
    /// and bump `record.version` so old sessions are re-authenticated.
    pub async fn admin_reset_mfa(&self, name: &str) -> Result<(), AccountError> {
        self.change(|state| {
            let entry = state.accounts.get(name).ok_or(AccountError::NotFound)?;
            let mut record = entry.record.clone();
            record.mfa_secret_sealed = None;
            record.mfa_pending_sealed = None;
            record.mfa_recovery_hashes.clear();
            record.mfa_last_step = None;
            record.version += 1;
            Ok((vec![AccountOp::PutAccount(record)], ()))
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::totp::{TOTP_PERIOD_SECS, totp_at};
    use zedis_connection::disable_keychain;

    fn totp_for(secret_b32: &str, unix_secs: u64) -> String {
        let raw = base32_decode(secret_b32).expect("base32");
        format!("{:06}", totp_at(&raw, unix_secs / TOTP_PERIOD_SECS))
    }

    #[tokio::test]
    async fn enroll_verify_replay_recovery_and_disable_cycle() {
        disable_keychain();
        let admin = AccountRecord {
            name: "alice".to_string(),
            role: Role::Admin,
            version: 1,
            ..Default::default()
        };
        let accounts = Accounts::in_memory(vec![admin]);

        let setup = accounts.setup_mfa("alice").await.expect("setup");
        assert!(!accounts.has_mfa("alice"), "pending setup does not enable MFA yet");
        assert!(setup.otpauth_uri.starts_with("otpauth://totp/Zedis:alice?secret="));

        let t0 = 1_700_000_010u64;
        assert_eq!(
            accounts
                .enable_mfa_at("alice", "000000", t0)
                .await
                .err()
                .map(|e| e.to_string()),
            Some("the verification code is not right".to_string())
        );

        let code0 = totp_for(&setup.secret, t0);
        let recovery = accounts.enable_mfa_at("alice", &code0, t0).await.expect("enable");
        assert_eq!(recovery.len(), 8);
        assert!(accounts.has_mfa("alice"));
        assert_eq!(
            accounts.version("alice"),
            Some(1),
            "enabling keeps the current session alive"
        );

        // Same TOTP step is rejected by the replay guard.
        assert!(
            !accounts
                .verify_mfa_code_at("alice", &code0, t0 + 1)
                .await
                .expect("replay check")
        );

        // Next TOTP step succeeds and advances the replay guard.
        let t1 = t0 + TOTP_PERIOD_SECS;
        let code1 = totp_for(&setup.secret, t1);
        assert!(accounts.verify_mfa_code_at("alice", &code1, t1).await.expect("step 1"));
        assert!(
            !accounts
                .verify_mfa_code_at("alice", &code1, t1 + 1)
                .await
                .expect("step 1 replay")
        );

        // Single-use recovery code works once, then fails.
        assert!(
            accounts
                .verify_mfa_code_at("alice", &recovery[0], t1)
                .await
                .expect("recovery 0")
        );
        assert!(
            !accounts
                .verify_mfa_code_at("alice", &recovery[0], t1)
                .await
                .expect("recovery 0 reuse")
        );

        // Disable consumes a fresh TOTP or remaining recovery code and bumps version.
        accounts
            .disable_mfa_at("alice", &recovery[1], t1)
            .await
            .expect("disable");
        assert!(!accounts.has_mfa("alice"));
        assert_eq!(accounts.version("alice"), Some(2));
    }
}
