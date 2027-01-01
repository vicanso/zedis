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

//! Pure-Rust RFC 6238 TOTP (HMAC-SHA1, Base32, `otpauth://` URI) and
//! single-use recovery code helpers.

use crate::auth::same;
use sha2::{Digest as _, Sha256};
use std::fmt;
use uuid::Uuid;

pub const TOTP_PERIOD_SECS: u64 = 30;
pub const TOTP_DIGITS: u32 = 6;
pub const TOTP_WINDOW_STEPS: u64 = 1;
pub const TOTP_SECRET_BYTES: usize = 20;
pub const RECOVERY_CODE_COUNT: usize = 8;

const BASE32_ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TotpError {
    InvalidBase32,
}

impl fmt::Display for TotpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidBase32 => write!(f, "invalid base32 secret"),
        }
    }
}

impl std::error::Error for TotpError {}

/// FIPS 180-4 SHA-1 digest over `data`. Used solely for RFC 6238 HMAC-SHA1
/// TOTP compatibility with authenticator apps; secrets and recovery codes use
/// AES-256-GCM and SHA-256.
fn sha1_digest(data: &[u8]) -> [u8; 20] {
    let mut state: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let bit_len = (data.len() as u64).wrapping_mul(8);

    let mut padded = Vec::with_capacity((data.len() + 9).div_ceil(64) * 64);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for block in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 80];
        for (i, word) in block.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }

        let [mut a, mut b, mut c, mut d, mut e] = state;
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDCu32),
                _ => (b ^ c ^ d, 0xCA62C1D6u32),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }

        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
    }

    let mut out = [0u8; 20];
    for (chunk, word) in out.as_chunks_mut::<4>().0.iter_mut().zip(state) {
        *chunk = word.to_be_bytes();
    }
    out
}

/// RFC 2104 HMAC-SHA1.
pub fn hmac_sha1(key: &[u8], message: &[u8]) -> [u8; 20] {
    const BLOCK: usize = 64;
    let mut padded_key = [0u8; BLOCK];
    if key.len() > BLOCK {
        padded_key[..20].copy_from_slice(&sha1_digest(key));
    } else {
        padded_key[..key.len()].copy_from_slice(key);
    }

    let mut inner = Vec::with_capacity(BLOCK + message.len());
    inner.extend_from_slice(&padded_key.map(|b| b ^ 0x36));
    inner.extend_from_slice(message);
    let inner_hash = sha1_digest(&inner);

    let mut outer = [0u8; BLOCK + 20];
    outer[..BLOCK].copy_from_slice(&padded_key.map(|b| b ^ 0x5c));
    outer[BLOCK..].copy_from_slice(&inner_hash);
    sha1_digest(&outer)
}

/// Unpadded uppercase RFC 4648 Base32 encoding.
pub fn base32_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity((bytes.len() * 8).div_ceil(5));
    let mut buffer: u32 = 0;
    let mut bits: u8 = 0;
    for &byte in bytes {
        buffer = (buffer << 8) | u32::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            let idx = ((buffer >> bits) & 0x1f) as usize;
            out.push(BASE32_ALPHABET[idx] as char);
        }
    }
    if bits > 0 {
        let idx = ((buffer << (5 - bits)) & 0x1f) as usize;
        out.push(BASE32_ALPHABET[idx] as char);
    }
    out
}

/// Case-insensitive RFC 4648 Base32 decoding, ignoring spaces/hyphens and trailing `=`.
pub fn base32_decode(input: &str) -> Result<Vec<u8>, TotpError> {
    let cleaned = input.trim().trim_end_matches('=');
    let mut out = Vec::with_capacity(cleaned.len() * 5 / 8);
    let mut buffer: u32 = 0;
    let mut bits: u8 = 0;
    for byte in cleaned.bytes() {
        if matches!(byte, b' ' | b'-') {
            continue;
        }
        let val = match byte.to_ascii_uppercase() {
            b'A'..=b'Z' => byte.to_ascii_uppercase() - b'A',
            b'2'..=b'7' => byte - b'2' + 26,
            _ => return Err(TotpError::InvalidBase32),
        };
        buffer = (buffer << 5) | u32::from(val);
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
        }
    }
    Ok(out)
}

/// Fresh 20-byte secret from OS CSPRNG (`Uuid::new_v4`).
pub fn generate_secret() -> [u8; TOTP_SECRET_BYTES] {
    let a = *Uuid::new_v4().as_bytes();
    let b = *Uuid::new_v4().as_bytes();
    let mut secret = [0u8; TOTP_SECRET_BYTES];
    secret[..16].copy_from_slice(&a);
    secret[16..].copy_from_slice(&b[..4]);
    secret
}

fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(byte as char),
            other => {
                use std::fmt::Write as _;
                let _ = write!(out, "%{other:02X}");
            }
        }
    }
    out
}

/// Standard `otpauth://` URI for QR generators and authenticator apps.
pub fn otpauth_uri(account: &str, secret_b32: &str) -> String {
    format!(
        "otpauth://totp/Zedis:{}?secret={secret_b32}&issuer=Zedis",
        percent_encode(account)
    )
}

/// RFC 4226 / RFC 6238 HMAC-SHA1 dynamic truncation for `digits` (6 or 8 in tests).
pub fn hotp_at(secret: &[u8], counter: u64, digits: u32) -> u32 {
    let hash = hmac_sha1(secret, &counter.to_be_bytes());
    let offset = (hash[19] & 0x0f) as usize;
    let binary = (u32::from(hash[offset] & 0x7f) << 24)
        | (u32::from(hash[offset + 1]) << 16)
        | (u32::from(hash[offset + 2]) << 8)
        | u32::from(hash[offset + 3]);
    binary % 10u32.pow(digits)
}

/// 6-digit TOTP code for time step `step`.
pub fn totp_at(secret: &[u8], step: u64) -> u32 {
    hotp_at(secret, step, TOTP_DIGITS)
}

/// Verify a user-supplied 6-digit TOTP `code` at `unix_secs` within ±1 step,
/// rejecting steps `<= last_step` to prevent replay within the validity window.
pub fn verify_totp_step(secret: &[u8], code: &str, unix_secs: u64, last_step: Option<u64>) -> Option<u64> {
    let trimmed = code.trim();
    if trimmed.len() != TOTP_DIGITS as usize || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let current = unix_secs / TOTP_PERIOD_SECS;
    let start = current.saturating_sub(TOTP_WINDOW_STEPS);
    let end = current.saturating_add(TOTP_WINDOW_STEPS);

    let mut matched = None;
    for step in start..=end {
        if last_step.is_some_and(|prev| step <= prev) {
            continue;
        }
        let expected = format!("{:06}", totp_at(secret, step));
        if same(expected.as_bytes(), trimmed.as_bytes()) && matched.is_none() {
            matched = Some(step);
        }
    }
    matched
}

/// Normalize and SHA-256 hash a recovery code (`xxxx-xxxx`, case- and dash-insensitive).
pub fn hash_recovery_code(input: &str) -> Option<String> {
    let clean: String = input
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if clean.len() != 8 || !clean.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return None;
    }
    let canonical = format!("{}-{}", &clean[..4], &clean[4..]);
    let digest = Sha256::digest(canonical.as_bytes());
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    Some(hex)
}

/// Generate [`RECOVERY_CODE_COUNT`] single-use recovery codes (`xxxx-xxxx`)
/// paired with their SHA-256 hex digests for at-rest storage.
pub fn generate_recovery_codes() -> (Vec<String>, Vec<String>) {
    let mut codes = Vec::with_capacity(RECOVERY_CODE_COUNT);
    let mut hashes = Vec::with_capacity(RECOVERY_CODE_COUNT);
    for _ in 0..RECOVERY_CODE_COUNT {
        let raw = Uuid::new_v4();
        let encoded = base32_encode(&raw.as_bytes()[..5]).to_ascii_lowercase();
        let formatted = format!("{}-{}", &encoded[..4], &encoded[4..8]);
        let digest = hash_recovery_code(&formatted).unwrap_or_default();
        codes.push(formatted);
        hashes.push(digest);
    }
    (codes, hashes)
}

/// Constant-time lookup across all stored recovery code digests.
pub fn find_matching_recovery_code(hashes: &[String], input: &str) -> Option<usize> {
    let digest = hash_recovery_code(input)?;
    let mut matched = None;
    for (idx, stored) in hashes.iter().enumerate() {
        if same(stored.as_bytes(), digest.as_bytes()) && matched.is_none() {
            matched = Some(idx);
        }
    }
    matched
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 6238 Appendix B SHA-1 test vectors (8 digits & 6-digit mod 10^6).
    #[test]
    fn rfc6238_sha1_test_vectors_match() {
        let secret = b"12345678901234567890";
        let cases: &[(u64, u32, u32)] = &[
            (59, 94_287_082, 287_082),
            (1_111_111_109, 7_081_804, 81_804),
            (1_111_111_111, 14_050_471, 50_471),
            (1_234_567_890, 89_005_924, 5_924),
            (2_000_000_000, 69_279_037, 279_037),
            (20_000_000_000, 65_353_130, 353_130),
        ];
        for &(ts, expected_8, expected_6) in cases {
            let step = ts / TOTP_PERIOD_SECS;
            assert_eq!(hotp_at(secret, step, 8), expected_8, "ts={ts}");
            assert_eq!(totp_at(secret, step), expected_6, "ts={ts}");
        }
    }

    #[test]
    fn base32_roundtrips_and_rejects_invalid_bytes() {
        let raw = b"12345678901234567890";
        let encoded = base32_encode(raw);
        assert_eq!(encoded, "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ");
        assert_eq!(base32_decode(&encoded).expect("decode"), raw);
        assert_eq!(
            base32_decode("gezd gnbv-gy3t qojq gezd gnbv gy3t qojq==").expect("flexible decode"),
            raw
        );
        assert_eq!(base32_decode("NOT!BASE32"), Err(TotpError::InvalidBase32));
    }

    #[test]
    fn totp_verification_honors_window_and_rejects_replays() {
        let secret = b"12345678901234567890";
        let step = 1_700_000_000 / TOTP_PERIOD_SECS;
        let ts = step * TOTP_PERIOD_SECS + 10;

        let code_prev = format!("{:06}", totp_at(secret, step - 1));
        let code_curr = format!("{:06}", totp_at(secret, step));
        let code_next = format!("{:06}", totp_at(secret, step + 1));
        let code_far = format!("{:06}", totp_at(secret, step + 2));

        assert_eq!(verify_totp_step(secret, &code_prev, ts, None), Some(step - 1));
        assert_eq!(verify_totp_step(secret, &code_curr, ts, None), Some(step));
        assert_eq!(verify_totp_step(secret, &code_next, ts, None), Some(step + 1));
        assert_eq!(verify_totp_step(secret, &code_far, ts, None), None);

        // Replay of the same or earlier step is refused; the next step succeeds.
        assert_eq!(verify_totp_step(secret, &code_curr, ts, Some(step)), None);
        assert_eq!(verify_totp_step(secret, &code_prev, ts, Some(step)), None);
        assert_eq!(verify_totp_step(secret, &code_next, ts, Some(step)), Some(step + 1));
    }

    #[test]
    fn otpauth_uri_encodes_account_and_recovery_codes_match_flexibly() {
        let secret = generate_secret();
        let b32 = base32_encode(&secret);
        assert_eq!(secret.len(), TOTP_SECRET_BYTES);
        assert_eq!(b32.len(), 32);
        let uri = otpauth_uri("alice+ops@example.com", &b32);
        assert_eq!(
            uri,
            format!("otpauth://totp/Zedis:alice%2Bops%40example.com?secret={b32}&issuer=Zedis")
        );

        let (codes, hashes) = generate_recovery_codes();
        assert_eq!(codes.len(), RECOVERY_CODE_COUNT);
        assert_eq!(hashes.len(), RECOVERY_CODE_COUNT);
        for (i, code) in codes.iter().enumerate() {
            assert_eq!(code.len(), 9);
            assert_eq!(&code[4..5], "-");
            let upper_spaced = code.replace('-', " ").to_ascii_uppercase();
            assert_eq!(find_matching_recovery_code(&hashes, &upper_spaced), Some(i));
        }
        assert_eq!(find_matching_recovery_code(&hashes, "0000-0000"), None);
        assert_eq!(find_matching_recovery_code(&hashes, "short"), None);
    }
}
