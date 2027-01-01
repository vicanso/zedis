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

//! OIDC discovery, JWKS caching with `kid`-miss cooldown refresh, ASN.1 JWK
//! encoding, JWS cryptographic verification, and ID-token claim validation.

use crate::auth::same;
use base64::{
    Engine as _,
    engine::general_purpose::{URL_SAFE, URL_SAFE_NO_PAD},
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::time::{Duration, Instant};
use zedis_connection::verify_jwk_signature;

/// Default leeway on `exp` and `nbf` claim comparisons.
pub(crate) const CLOCK_SKEW_SECS: u64 = 60;
/// Minimum interval between automatic JWKS refreshes triggered by an unknown `kid`.
pub(crate) const DEFAULT_JWKS_COOLDOWN: Duration = Duration::from_secs(30);

/// Subset of `/.well-known/openid-configuration` needed for Authorization Code + PKCE.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct DiscoveryDoc {
    pub issuer: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub jwks_uri: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub(crate) struct JwksDoc {
    #[serde(default)]
    pub keys: Vec<Jwk>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct Jwk {
    pub kty: String,
    #[serde(default)]
    pub kid: Option<String>,
    #[serde(default, rename = "use")]
    pub key_use: Option<String>,
    #[serde(default)]
    pub key_ops: Option<Vec<String>>,
    #[serde(default)]
    pub alg: Option<String>,
    #[serde(default)]
    pub n: Option<String>,
    #[serde(default)]
    pub e: Option<String>,
    #[serde(default)]
    pub crv: Option<String>,
    #[serde(default)]
    pub x: Option<String>,
    #[serde(default)]
    pub y: Option<String>,
}

#[derive(Debug, Deserialize)]
struct JwtHeader {
    alg: String,
    #[serde(default)]
    kid: Option<String>,
}

#[derive(Debug)]
pub(crate) struct ClaimExpectations<'a> {
    pub issuer: &'a str,
    pub client_id: &'a str,
    pub nonce: &'a str,
    pub now_secs: u64,
    pub clock_skew_secs: u64,
}

pub(crate) struct JwksCache {
    keys: Vec<Jwk>,
    last_refresh: Option<Instant>,
    cooldown: Duration,
}

impl JwksCache {
    pub(crate) fn new(cooldown: Duration) -> Self {
        Self {
            keys: Vec::new(),
            last_refresh: None,
            cooldown,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_keys(keys: Vec<Jwk>, cooldown: Duration) -> Self {
        Self {
            keys,
            last_refresh: Some(Instant::now()),
            cooldown,
        }
    }

    /// Look up `kid` (or unambiguous matching key if `kid` omitted) in the
    /// cache, returning `Some(&Jwk)` or `None`.
    fn find_key(&self, alg: &str, kid: Option<&str>) -> Option<&Jwk> {
        let mut matches = self.keys.iter().filter(|jwk| jwk.supports(alg, kid));
        let first = matches.next()?;
        // Reject ambiguous JWKS when the JWT header omits `kid` and multiple
        // compatible signing keys exist.
        if kid.is_none() && matches.next().is_some() {
            return None;
        }
        Some(first)
    }

    fn can_refresh(&self) -> bool {
        match self.last_refresh {
            None => true,
            Some(at) => at.elapsed() >= self.cooldown,
        }
    }

    fn replace(&mut self, keys: Vec<Jwk>) {
        self.keys = keys;
        self.last_refresh = Some(Instant::now());
    }
}

impl Jwk {
    fn supports(&self, alg: &str, kid: Option<&str>) -> bool {
        if let Some(expected_kid) = kid
            && self.kid.as_deref() != Some(expected_kid)
        {
            return false;
        }
        if let Some(use_) = self.key_use.as_deref()
            && use_ != "sig"
        {
            return false;
        }
        if let Some(ops) = &self.key_ops
            && !ops.iter().any(|op| op == "verify")
        {
            return false;
        }
        if let Some(jwk_alg) = self.alg.as_deref()
            && jwk_alg != alg
        {
            return false;
        }
        match alg {
            "RS256" | "RS384" | "RS512" => self.kty == "RSA",
            "ES256" => self.kty == "EC" && self.crv.as_deref() == Some("P-256"),
            "ES384" => self.kty == "EC" && self.crv.as_deref() == Some("P-384"),
            _ => false,
        }
    }

    fn encode_verification_materials(&self, alg: &str, raw_sig: &[u8]) -> Result<(Vec<u8>, Vec<u8>), String> {
        match alg {
            "RS256" | "RS384" | "RS512" => {
                let n = b64u_decode(self.n.as_deref().ok_or("RSA JWK missing `n`")?)?;
                let e = b64u_decode(self.e.as_deref().ok_or("RSA JWK missing `e`")?)?;
                let der_pub = encode_rsa_pkcs1_public_key(&n, &e)?;
                Ok((der_pub, raw_sig.to_vec()))
            }
            "ES256" | "ES384" => {
                let coord_len = if alg == "ES256" { 32 } else { 48 };
                let x = b64u_decode(self.x.as_deref().ok_or("EC JWK missing `x`")?)?;
                let y = b64u_decode(self.y.as_deref().ok_or("EC JWK missing `y`")?)?;
                let point = encode_ec_uncompressed_point(&x, &y, coord_len)?;
                let der_sig = ecdsa_fixed_to_der(raw_sig, coord_len)?;
                Ok((point, der_sig))
            }
            other => Err(format!("unsupported JWT alg `{other}`")),
        }
    }
}

pub(crate) fn b64u_encode(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

pub(crate) fn b64u_decode(input: &str) -> Result<Vec<u8>, String> {
    let trimmed = input.trim();
    if trimmed.contains('=') {
        URL_SAFE
            .decode(trimmed)
            .map_err(|e| format!("invalid base64url encoding: {e}"))
    } else {
        URL_SAFE_NO_PAD
            .decode(trimmed)
            .map_err(|e| format!("invalid base64url encoding: {e}"))
    }
}

fn push_der_len(out: &mut Vec<u8>, len: usize) {
    if len < 0x80 {
        out.push(len as u8);
    } else if len <= 0xff {
        out.push(0x81);
        out.push(len as u8);
    } else {
        out.push(0x82);
        out.push((len >> 8) as u8);
        out.push((len & 0xff) as u8);
    }
}

fn encode_asn1_unsigned_integer(raw: &[u8]) -> Vec<u8> {
    let stripped = match raw.iter().position(|&b| b != 0) {
        Some(idx) => &raw[idx..],
        None => &[0u8][..],
    };
    let needs_pad = stripped[0] & 0x80 != 0;
    let val_len = stripped.len() + usize::from(needs_pad);
    let mut out = Vec::with_capacity(4 + val_len);
    out.push(0x02);
    push_der_len(&mut out, val_len);
    if needs_pad {
        out.push(0x00);
    }
    out.extend_from_slice(stripped);
    out
}

/// Encode JWK `(n, e)` into PKCS#1 `RSAPublicKey ::= SEQUENCE { modulus INTEGER, publicExponent INTEGER }`.
pub(crate) fn encode_rsa_pkcs1_public_key(n: &[u8], e: &[u8]) -> Result<Vec<u8>, String> {
    let n_trimmed = match n.iter().position(|&b| b != 0) {
        Some(idx) => &n[idx..],
        None => return Err("RSA JWK modulus is zero".to_string()),
    };
    if n_trimmed.len() < 256 {
        return Err("RSA JWK modulus is smaller than 2048 bits".to_string());
    }
    if e.iter().all(|&b| b == 0) {
        return Err("RSA JWK exponent is zero".to_string());
    }
    let int_n = encode_asn1_unsigned_integer(n_trimmed);
    let int_e = encode_asn1_unsigned_integer(e);
    let seq_len = int_n.len() + int_e.len();
    let mut der = Vec::with_capacity(4 + seq_len);
    der.push(0x30);
    push_der_len(&mut der, seq_len);
    der.extend_from_slice(&int_n);
    der.extend_from_slice(&int_e);
    Ok(der)
}

fn pad_coord(bytes: &[u8], coord_len: usize) -> Result<Vec<u8>, String> {
    let stripped = match bytes.iter().position(|&b| b != 0) {
        Some(idx) => &bytes[idx..],
        None => &[][..],
    };
    if stripped.len() > coord_len {
        return Err("EC JWK coordinate exceeds curve byte length".to_string());
    }
    let mut out = vec![0u8; coord_len];
    let offset = coord_len - stripped.len();
    out[offset..].copy_from_slice(stripped);
    Ok(out)
}

/// Encode EC JWK `(x, y)` into uncompressed SEC1 point `0x04 || x || y`.
pub(crate) fn encode_ec_uncompressed_point(x: &[u8], y: &[u8], coord_len: usize) -> Result<Vec<u8>, String> {
    let px = pad_coord(x, coord_len)?;
    let py = pad_coord(y, coord_len)?;
    let mut out = Vec::with_capacity(1 + coord_len * 2);
    out.push(0x04);
    out.extend_from_slice(&px);
    out.extend_from_slice(&py);
    Ok(out)
}

/// Convert JOSE IEEE P1363 `(r || s)` ECDSA signature into ASN.1 DER `SEQUENCE { INTEGER r, INTEGER s }`.
pub(crate) fn ecdsa_fixed_to_der(raw: &[u8], coord_len: usize) -> Result<Vec<u8>, String> {
    if raw.len() != coord_len * 2 {
        return Err(format!(
            "invalid ECDSA signature length: expected {}, got {}",
            coord_len * 2,
            raw.len()
        ));
    }
    let (r, s) = raw.split_at(coord_len);
    let r_int = encode_asn1_unsigned_integer(r);
    let s_int = encode_asn1_unsigned_integer(s);
    let seq_len = r_int.len() + s_int.len();
    let mut der = Vec::with_capacity(4 + seq_len);
    der.push(0x30);
    push_der_len(&mut der, seq_len);
    der.extend_from_slice(&r_int);
    der.extend_from_slice(&s_int);
    Ok(der)
}

/// Convert ASN.1 DER `SEQUENCE { INTEGER r, INTEGER s }` into fixed-width JOSE `(r || s)` (tests).
#[cfg(test)]
pub(crate) fn ecdsa_der_to_fixed(der: &[u8], coord_len: usize) -> Result<Vec<u8>, String> {
    fn read_len(bytes: &[u8]) -> Result<(usize, usize), String> {
        let first = *bytes.first().ok_or("truncated DER length")?;
        if first < 0x80 {
            Ok((usize::from(first), 1))
        } else if first == 0x81 {
            let b = *bytes.get(1).ok_or("truncated DER length")?;
            Ok((usize::from(b), 2))
        } else {
            Err("unsupported DER length".to_string())
        }
    }
    fn read_int(bytes: &[u8]) -> Result<(&[u8], usize), String> {
        if bytes.first() != Some(&0x02) {
            return Err("expected ASN.1 INTEGER".to_string());
        }
        let (len, hdr) = read_len(&bytes[1..])?;
        let end = 1 + hdr + len;
        let val = bytes.get(1 + hdr..end).ok_or("truncated ASN.1 INTEGER")?;
        Ok((val, end))
    }

    if der.first() != Some(&0x30) {
        return Err("expected ASN.1 SEQUENCE".to_string());
    }
    let (seq_len, hdr) = read_len(&der[1..])?;
    let body = der.get(1 + hdr..1 + hdr + seq_len).ok_or("truncated SEQUENCE")?;
    let (r, r_used) = read_int(body)?;
    let (s, _) = read_int(&body[r_used..])?;
    let mut out = pad_coord(r, coord_len)?;
    out.extend_from_slice(&pad_coord(s, coord_len)?);
    Ok(out)
}

fn supported_alg(alg: &str) -> bool {
    matches!(alg, "RS256" | "RS384" | "RS512" | "ES256" | "ES384")
}

/// Verify compact JWS `token` against cached JWKS (refreshing at most once per
/// cooldown when `kid` is unseen) and validate standard OIDC ID-token claims.
pub(crate) fn verify_id_token(
    token: &str,
    cache: &mut JwksCache,
    expect: &ClaimExpectations<'_>,
    mut refresh_jwks: impl FnMut() -> Result<Vec<Jwk>, String>,
) -> Result<Map<String, Value>, String> {
    let mut parts = token.split('.');
    let (Some(header_b64), Some(payload_b64), Some(sig_b64), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err("ID token is not a three-part JWS".to_string());
    };

    let header_bytes = b64u_decode(header_b64)?;
    let header: JwtHeader = serde_json::from_slice(&header_bytes).map_err(|e| format!("invalid JWT header: {e}"))?;
    if !supported_alg(&header.alg) {
        return Err(format!("unsupported JWT algorithm `{}`", header.alg));
    }

    let jwk = if let Some(found) = cache.find_key(&header.alg, header.kid.as_deref()) {
        found.clone()
    } else if cache.can_refresh() {
        let fresh = refresh_jwks()?;
        cache.replace(fresh);
        cache
            .find_key(&header.alg, header.kid.as_deref())
            .cloned()
            .ok_or_else(|| "no matching signing JWK found".to_string())?
    } else {
        return Err("no matching signing JWK found".to_string());
    };

    let raw_sig = b64u_decode(sig_b64)?;
    let (pubkey, sig) = jwk.encode_verification_materials(&header.alg, &raw_sig)?;
    let signing_input = format!("{header_b64}.{payload_b64}");
    verify_jwk_signature(&header.alg, &pubkey, signing_input.as_bytes(), &sig)?;

    let payload_bytes = b64u_decode(payload_b64)?;
    let claims: Map<String, Value> =
        serde_json::from_slice(&payload_bytes).map_err(|e| format!("invalid JWT claims JSON: {e}"))?;
    verify_claims(&claims, expect)?;
    Ok(claims)
}

/// Validate `iss`, `aud` (+ `azp`), `exp`, `nbf`, and constant-time `nonce`.
pub(crate) fn verify_claims(claims: &Map<String, Value>, expect: &ClaimExpectations<'_>) -> Result<(), String> {
    let iss = claims
        .get("iss")
        .and_then(Value::as_str)
        .ok_or("ID token missing `iss` claim")?;
    if iss.trim_end_matches('/') != expect.issuer.trim_end_matches('/') {
        return Err(format!("ID token `iss` mismatch: {iss}"));
    }

    let aud_ok = match claims.get("aud") {
        Some(Value::String(single)) => single == expect.client_id,
        Some(Value::Array(list)) => list.iter().filter_map(Value::as_str).any(|a| a == expect.client_id),
        _ => false,
    };
    if !aud_ok {
        return Err("ID token `aud` does not include client_id".to_string());
    }
    if let Some(azp) = claims.get("azp").and_then(Value::as_str)
        && azp != expect.client_id
    {
        return Err(format!("ID token `azp` mismatch: {azp}"));
    }

    let exp = claims
        .get("exp")
        .and_then(Value::as_u64)
        .ok_or("ID token missing integer `exp` claim")?;
    if expect.now_secs > exp.saturating_add(expect.clock_skew_secs) {
        return Err("ID token has expired".to_string());
    }

    if let Some(nbf_val) = claims.get("nbf") {
        let nbf = nbf_val.as_u64().ok_or("ID token `nbf` must be an integer timestamp")?;
        if expect.now_secs.saturating_add(expect.clock_skew_secs) < nbf {
            return Err("ID token is not valid yet (`nbf`)".to_string());
        }
    }

    let nonce = claims
        .get("nonce")
        .and_then(Value::as_str)
        .ok_or("ID token missing `nonce` claim")?;
    if !same(nonce.as_bytes(), expect.nonce.as_bytes()) {
        return Err("ID token `nonce` mismatch".to_string());
    }
    Ok(())
}
