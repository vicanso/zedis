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

//! Native JWS/JWK signature verification (and PKCS#8 test signing) backed by
//! `rustls`'s bundled `*ring*` provider — keeping `Cargo.lock` dependency-free.

use crate::tls_connection::{install_crypto_provider, ring_crypto_provider};
use rustls::SignatureScheme;
use rustls::crypto::ring::sign::any_supported_type;
use rustls_pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};

fn scheme_for_alg(alg: &str) -> Result<SignatureScheme, String> {
    match alg {
        "RS256" => Ok(SignatureScheme::RSA_PKCS1_SHA256),
        "RS384" => Ok(SignatureScheme::RSA_PKCS1_SHA384),
        "RS512" => Ok(SignatureScheme::RSA_PKCS1_SHA512),
        "ES256" => Ok(SignatureScheme::ECDSA_NISTP256_SHA256),
        "ES384" => Ok(SignatureScheme::ECDSA_NISTP384_SHA384),
        other => Err(format!("unsupported JWT signature algorithm: {other}")),
    }
}

/// Verify a JWS signature using `rustls`'s `*ring*` verification algorithms.
///
/// For RSA algorithms (`RS256`/`RS384`/`RS512`), `public_key` must be PKCS#1
/// `RSAPublicKey` DER (`SEQUENCE { INTEGER n, INTEGER e }`).
/// For ECDSA (`ES256`/`ES384`), `public_key` must be an uncompressed SEC1 point
/// (`0x04 || x || y`) and `signature` must be ASN.1 DER `SEQUENCE { r, s }`.
pub fn verify_jwk_signature(alg: &str, public_key: &[u8], message: &[u8], signature: &[u8]) -> Result<(), String> {
    install_crypto_provider();
    let scheme = scheme_for_alg(alg)?;
    let provider = ring_crypto_provider();
    let algs = provider
        .signature_verification_algorithms
        .mapping
        .iter()
        .find(|(s, _)| *s == scheme)
        .map(|(_, list)| *list)
        .ok_or_else(|| format!("no verification algorithm registered for {alg}"))?;

    for verifier in algs {
        if verifier.verify_signature(public_key, message, signature).is_ok() {
            return Ok(());
        }
    }
    Err("JWT signature verification failed".to_string())
}

/// Sign `message` with a PKCS#8 DER private key (`RS256`/`RS384`/`RS512`/`ES256`/`ES384`),
/// returning PKCS#1 bytes for RSA or ASN.1 DER `(r, s)` for ECDSA.
pub fn sign_pkcs8_jws(pkcs8_der: &[u8], alg: &str, message: &[u8]) -> Result<Vec<u8>, String> {
    install_crypto_provider();
    let scheme = scheme_for_alg(alg)?;
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(pkcs8_der));
    let signing_key = any_supported_type(&key).map_err(|e| format!("invalid PKCS#8 key: {e}"))?;
    let signer = signing_key
        .choose_scheme(&[scheme])
        .ok_or_else(|| format!("key does not support {alg}"))?;
    signer.sign(message).map_err(|e| format!("JWS signing failed: {e}"))
}
