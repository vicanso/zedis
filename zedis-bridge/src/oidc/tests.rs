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

use super::jwt::{ecdsa_der_to_fixed, verify_id_token};
use super::*;
use crate::accounts::{Accounts, Signup};
use crate::api::AppState;
use crate::audit::Audit;
use crate::auth;
use crate::extensions::BridgeExtensions;
use crate::prom_metrics::{MetricsAccess, PromMetrics};
use axum::{Json, Router, http::StatusCode, routing::get, routing::post};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use serde_json::json;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use zedis_connection::{disable_keychain, install_crypto_provider, sign_pkcs8_jws};

const RSA1_PKCS8_B64: &str = "MIIEvwIBADANBgkqhkiG9w0BAQEFAASCBKkwggSlAgEAAoIBAQDZTqO45GtSJtcydBqTqTfdAz+HLSBLlDy/0EXCQichmvQBmKYuul+KSU4dob6TRjpILDjLjE2JggOANwvOzZ8+7IHBb3b271gO5fDpWhH1vYe3xFXX6MaBtbJmWzKWHdOKZ+PAh3GbVP2wlhLGlBR2A/11l7ckf6SzdyJvqV7ChdqfuUykkAFQD8ujlgK2wopojF3hbIVBLJRuvALXCRcBg2Y73OtBPcTRwhktE9pgkD5kuARo0JwKPZFnj6xVOtXDIzdfRwIlGlTlQ26gBzs9TFj1bfqybdP5nzeyDWv0EpmUaXxc55H+aijRY+OGlj+AmJ3jUKtym4rtrAApod7rAgMBAAECggEACsJ/Ds+YlMfBjgj7q+YMExBvG9VbLQLZAzJf0d+OqnZOsKmLSPMHegRpLsRseERY7GvsIAABctaSL84J8qJxyR7Sye4n+NAfDxXJmPRRwVYyGyJIkdk/wvppK/JGDfLKH6dHOqg6MtPBf/XeViDM5o8KBMGPWupLEGvMs7SyMXVx0ACcyoIFPKuStOYptwkqyQ4CdIIQn0vajawHEEjvppe1yUphPDCvSqkp6Wv4l4U8of/p+G6w5uA4FeOQ2jcPmSSvYbeXAQaz4rpy2J68F7shcCGjIMjfO/kt2+/h6tJa3XhmaYxDUsDlm6s5iW4zgKFeU5qVEHOCZs0MVH2FMQKBgQD/mgwhER3eWChEg6ozRchXNPWn53/M/kffztV1DLq2qbMx5yCgUNxY9Z+fet8FU6EE3Dd4IuaQEj48qH9yEGUBUle8zL92zTznLN0mwN4rDzh/2BkTkf1/U71thFlUieki+/1V0EAHvS/v2iDDgfrcv51H+toVHGbea6rtCyOz+QKBgQDZpVFHajNwTjnH734am77POsiv8JMW+vyK2ZpJmqgASpwvhMRMUGWQhEsjQ8TOdr2C9jIiDxyrC95HZ8JN2d3QAbHMRXSh76xxyeMKVOXzML4AdddJ3U2J1RrXQ+RiTiJjR+7hrppgIDvZx3e6l4WeA5NcdUpG5CngoUnNLfebAwKBgQC1au14+uEsU34hQyKmybzsyNYjmpiHM2RoYjH3plVQGRrrLJVntHzxV0U4uMlayoTbIkLsrjjfwVMTUrVCjIhka8GCbADpnbrAioNdYj9OaLs9YnBKB7DZkuI8vVd6PXiQMDMbmXgZBhrkLvpaSgN4czh7Qn1Pxpzs+ZaUMPfiYQKBgQDUOP8oQ8YknCJ7cmvkRjmomAlYhZznq5TVT5nCa6ulnRruuucuArcGU/lwSYR+Tgo8yRPZYiLyJoB34BT3FJnVWdGk/ZTc0nez/MgGKwKOP9kFWeKzg7c3zzR88xafRNEDPgEQztB5KvUxRe7ZYyZHDfWDElt7BMBQ6PStvUTTQQKBgQDcxTSCbDB04QiEkvgdNHP17dKzCpElOsqZTwHWhC+KvHfXFRT1SacF3B6wTcjnIAZPA/mD3hxT0JqeegR4xbzwh4VwPH0ovT/4i6dh1fktAp9gBhF1zqGX/ZqLeozbz1+ohgNsadWVA0SmMPYRYfwSSEPvpqXxoVByjXc32ZOamg==";
const RSA1_N: &str = "2U6juORrUibXMnQak6k33QM_hy0gS5Q8v9BFwkInIZr0AZimLrpfiklOHaG-k0Y6SCw4y4xNiYIDgDcLzs2fPuyBwW929u9YDuXw6VoR9b2Ht8RV1-jGgbWyZlsylh3TimfjwIdxm1T9sJYSxpQUdgP9dZe3JH-ks3cib6lewoXan7lMpJABUA_Lo5YCtsKKaIxd4WyFQSyUbrwC1wkXAYNmO9zrQT3E0cIZLRPaYJA-ZLgEaNCcCj2RZ4-sVTrVwyM3X0cCJRpU5UNuoAc7PUxY9W36sm3T-Z83sg1r9BKZlGl8XOeR_moo0WPjhpY_gJid41CrcpuK7awAKaHe6w";
const RSA1_E: &str = "AQAB";

const RSA2_PKCS8_B64: &str = "MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQCzLtP0wBF/wkLVmUt5BJMVuznkxRbeHs0lOggz7i5D/rrqEcka43VtpI5XDyHNAKHrqgv38m4IhvxESPD1P/cLvDsSpzuIPH6A3/90BT5x1teq7BJK2qYqhz0PUUN7XGK1vDzELqWCymLuSNzKaxm8rVEa6vPs5u/PsVL6Tn4huphyof3UnBsWTjxVP8k4T69gam2K+RMvT8WVkKr8duNxDtjlv3AlH9mvcb3VUTpYk8aqGAtycG4IK7AaYT3ckSuULCLn+fCnpMcUdvHSXqNoSLXlFJGLiaEfZIWlCKLZQmSpRQ4+45m6TW5UZXboUOqwnQFTxoXviIhJZroX23HLAgMBAAECggEAKvwu6OYyzH1j3y4ZRvzr9CioKNOHOt4UxLt5QEwBWVqAqKp/ni22/AigBQ6iQzXFom121ZKZBv6rAg6lj5A6ydvsJ/tqcrJgfrY96C1h35l0v5JGiSKO/mDXKxeJosx0+bggs8ek+Q1oUlW0cfLjh7nkXRrETa7RFPgrOdUeuSRNpi+aUrK+xRSzDNqpqgywF6+PbvbrpwhClCgPkcm7wIPxWY3VKkGPdWikJS+mDGZisqND4vfG/DpBnNvgl7yBXcoifrvWzf8FMoP2zYunDG0cfWj98wf8GuxsmDqTjtgiyapNyDTtvOqYooZpwIOpsdEL80fWsNzFhRTdFjKIgQKBgQDb70jD6NFtCyy6PTADbOe//uKqdUEiV4GxI6akZ4bHN8aEMwGInyPqHicV9r7q0qeb6fdy4+ffQuaRG8P9A3KQCek/c+NuD1jgJFYtDc0hE75Bl4DL4ZfiyWOtXQ1JvrZ6r0mQqmQUVio5fQQhS6tEWMsNrHmrALNTXN7dIyPbIQKBgQDQkM926XZPeaKpgYOy1GNwTZK38FPCHJ425JFrJcUAJeDWveSECIda0thTCcosape9DVdtoZcEh09Aa+nbaW72S9c4oay2FYwq6RMqzfj2CQz2lybh5eYqBDB2xLjzJkZ1ANYEKpUc9H8U+UOhP0pU79ugq6KJT8Hr6etRANZ7awKBgHM9un8M60+b31/m19Wzputvfw2aSvrXp1lOOO9EX9bbXuW+ZDtWR9dQ3WIg3IDmyHRl8Ab/bGwL/gxi5BsbR1g6GUHqU21EFWm9IHqTFL0UP0jXPeGW36Mxq00XyPKvP6ahWoa3AaG2VIGzBAr+P0ucyyjrCwWTZGN18kElPJCBAoGAepllGsVJopYho/pZ7Dkk6tLut+kxkx03c5UQViexkdCyRgkB1wscZasjNky+5zURVTQOfIdMOoE/eOL2aN+lNmqGbOe8mpw39NFlTvgcrKPNVvarCIcXsQMdafNhtKx/JjADnhdZ59dhDHcp5hNKInuMYvoBZS3ZFFBA3zDa41kCgYEAiKcciO3brQVRtv6lQXeTCot/n+e49KIq2UQznluKFBvJMg8ygHd3z1833vq1MBw6af+SuOhdPQe4wchy2eU76SXUWHtBjlEmJyIMMaBdSjfmbM4AAdaemZSbkUtzFCmPcPfC5Lyql/12a2ZwKt7bRjNb91C/4TmZQZ6r2/oVNKE=";
const RSA2_N: &str = concat!(
    "sy7T9MARf8JC1ZlLeQSTFbs55MUW3h7NJToIM-4uQ_666hHJGuN1b",
    "aSOVw8hzQCh66oL9_JuCIb8REjw9T_3C7w7Eqc7iDx-gN__dAU-cdbXquwSStqmKoc9D1FDe1xitbw8xC6lgspi7kjcymsZvK1RGurz7Obvz7FS-k5-IbqYcqH91JwbFk48VT_JOE-vYGptivkTL0_FlZCq_HbjcQ7Y5b9wJR_Zr3G91VE6WJPGqhgLcnBuCCuwGmE93JErlCwi5_nwp6THFHbx0l6jaEi15RSRi4mhH2SFpQii2UJkqUUOPuOZuk1uVGV26FDqsJ0BU8aF74iISWa6F9txyw"
);
const RSA2_E: &str = "AQAB";

const EC1_PKCS8_B64: &str = "MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgCrNwxDAlNuZk+yFo3B+viuN+DOx8Wza4UkswXND/5TChRANCAASeuZ1NWzshohLnioigwzinV64qRl/uqfmUToH72tZ+ldSncK4IqFoM5ZL5fgAlhsm1jDKsRs1jbqjyeU6b9ES4";
const EC1_X: &str = "nrmdTVs7IaIS54qIoMM4p1euKkZf7qn5lE6B-9rWfpU";
const EC1_Y: &str = "1KdwrgioWgzlkvl-ACWGybWMMqxGzWNuqPJ5Tpv0RLg";

fn rsa_jwk(kid: &str, n: &str, e: &str) -> Jwk {
    Jwk {
        kty: "RSA".to_string(),
        kid: Some(kid.to_string()),
        key_use: Some("sig".to_string()),
        key_ops: None,
        alg: None,
        n: Some(n.to_string()),
        e: Some(e.to_string()),
        crv: None,
        x: None,
        y: None,
    }
}

fn ec_jwk(kid: &str, x: &str, y: &str) -> Jwk {
    Jwk {
        kty: "EC".to_string(),
        kid: Some(kid.to_string()),
        key_use: Some("sig".to_string()),
        key_ops: None,
        alg: None,
        n: None,
        e: None,
        crv: Some("P-256".to_string()),
        x: Some(x.to_string()),
        y: Some(y.to_string()),
    }
}

fn sign_test_jwt(kid: Option<&str>, alg: &str, pkcs8_b64: &str, claims: &Value) -> String {
    let header = match kid {
        Some(k) => json!({ "alg": alg, "typ": "JWT", "kid": k }),
        None => json!({ "alg": alg, "typ": "JWT" }),
    };
    let h = b64u_encode(&serde_json::to_vec(&header).expect("hdr json"));
    let p = b64u_encode(&serde_json::to_vec(claims).expect("claims json"));
    let input = format!("{h}.{p}");
    let der = B64.decode(pkcs8_b64).expect("pkcs8");
    let raw_sig = sign_pkcs8_jws(&der, alg, input.as_bytes()).expect("sign");
    let sig = if alg == "ES256" {
        ecdsa_der_to_fixed(&raw_sig, 32).expect("der to fixed")
    } else {
        raw_sig
    };
    format!("{input}.{}", b64u_encode(&sig))
}

fn base_claims(now: u64, nonce: &str) -> Value {
    json!({
        "iss": "https://idp.example.com",
        "sub": "user-123",
        "aud": "zedis-web",
        "exp": now + 300,
        "iat": now,
        "nonce": nonce,
        "email": "alice@example.com",
        "groups": ["devs"]
    })
}

fn expectations(now: u64, nonce: &str) -> ClaimExpectations<'_> {
    ClaimExpectations {
        issuer: "https://idp.example.com",
        client_id: "zedis-web",
        nonce,
        now_secs: now,
        clock_skew_secs: CLOCK_SKEW_SECS,
    }
}

#[test]
fn config_validation_redacts_secret_and_maps_roles() {
    let empty = OidcSettings::default();
    assert!(OidcConfig::from_settings(&empty).expect("empty ok").is_none());

    // Missing required fields fail fast.
    let partial = OidcSettings {
        issuer: Some("https://idp.example.com".to_string()),
        ..Default::default()
    };
    assert!(OidcConfig::from_settings(&partial).is_err());

    // Invalid default role or role map fails fast.
    let bad_role = OidcSettings {
        default_role: Some("superuser".to_string()),
        ..Default::default()
    };
    assert!(OidcConfig::from_settings(&bad_role).is_err());

    let bad_map = OidcSettings {
        issuer: Some("https://idp.example.com".to_string()),
        client_id: Some("cid".to_string()),
        redirect_url: Some("https://zedis.example.com/v1/auth/oidc/callback".to_string()),
        role_map: Some("admins=root".to_string()),
        ..Default::default()
    };
    assert!(OidcConfig::from_settings(&bad_map).is_err());

    let valid = OidcSettings {
        issuer: Some("https://idp.example.com".to_string()),
        client_id: Some("cid".to_string()),
        client_secret: Some("super-secret-value".to_string()),
        redirect_url: Some("https://zedis.example.com/v1/auth/oidc/callback".to_string()),
        role_map: Some("admins=admin,devs=full,viewers=read_only".to_string()),
        jit: true,
        ..Default::default()
    };
    let debug_settings = format!("{valid:?}");
    assert!(!debug_settings.contains("super-secret-value"));
    assert!(debug_settings.contains("[REDACTED]"));

    let cfg = OidcConfig::from_settings(&valid).expect("valid").expect("some");
    let debug_cfg = format!("{cfg:?}");
    assert!(!debug_cfg.contains("super-secret-value"));
    assert!(debug_cfg.contains("[REDACTED]"));

    // Highest privilege wins; no match returns None (so default_role is used for new users).
    assert_eq!(
        cfg.resolve_mapped_role(&["viewers".to_string(), "admins".to_string(), "devs".to_string()]),
        Some(Role::Admin)
    );
    assert_eq!(
        cfg.resolve_mapped_role(&["viewers".to_string(), "devs".to_string()]),
        Some(Role::Full)
    );
    assert_eq!(cfg.resolve_mapped_role(&["other".to_string()]), None);
}

#[test]
fn verifies_rs256_rs384_rs512_and_es256_and_rejects_bad_signatures_and_claims() {
    let now = 1_750_000_000u64;
    let nonce = "nonce-123";
    let mut cache = JwksCache::with_keys(
        vec![rsa_jwk("kid-1", RSA1_N, RSA1_E), ec_jwk("ec-1", EC1_X, EC1_Y)],
        Duration::from_secs(60),
    );
    let expect = expectations(now, nonce);

    for alg in ["RS256", "RS384", "RS512"] {
        let token = sign_test_jwt(Some("kid-1"), alg, RSA1_PKCS8_B64, &base_claims(now, nonce));
        let claims = verify_id_token(&token, &mut cache, &expect, || Ok(Vec::new())).expect(alg);
        assert_eq!(claims["email"], "alice@example.com");
    }

    // ES256 signature & array aud + matching azp.
    let mut ec_claims = base_claims(now, nonce);
    ec_claims["aud"] = json!(["other-app", "zedis-web"]);
    ec_claims["azp"] = json!("zedis-web");
    let es_token = sign_test_jwt(Some("ec-1"), "ES256", EC1_PKCS8_B64, &ec_claims);
    assert!(verify_id_token(&es_token, &mut cache, &expect, || Ok(Vec::new())).is_ok());

    // Tampered payload fails cryptographic signature check.
    let mut parts: Vec<&str> = es_token.split('.').collect();
    let tampered_payload = b64u_encode(&serde_json::to_vec(&json!({"sub":"mallory"})).expect("json"));
    parts[1] = &tampered_payload;
    let tampered = parts.join(".");
    assert!(verify_id_token(&tampered, &mut cache, &expect, || Ok(Vec::new())).is_err());

    // `alg=none` rejected.
    let none_hdr = b64u_encode(br#"{"alg":"none"}"#);
    let none_pay = b64u_encode(&serde_json::to_vec(&base_claims(now, nonce)).expect("json"));
    assert!(
        verify_id_token(&format!("{none_hdr}.{none_pay}."), &mut cache, &expect, || Ok(
            Vec::new()
        ))
        .is_err()
    );

    // Claim validations: expired, premature nbf, wrong iss, wrong aud, wrong azp, wrong nonce.
    let mut bad = base_claims(now, nonce);
    bad["exp"] = json!(now - 120);
    let tok = sign_test_jwt(Some("kid-1"), "RS256", RSA1_PKCS8_B64, &bad);
    assert!(verify_id_token(&tok, &mut cache, &expect, || Ok(Vec::new())).is_err());

    let mut bad = base_claims(now, nonce);
    bad["nbf"] = json!(now + 120);
    let tok = sign_test_jwt(Some("kid-1"), "RS256", RSA1_PKCS8_B64, &bad);
    assert!(verify_id_token(&tok, &mut cache, &expect, || Ok(Vec::new())).is_err());

    let mut bad = base_claims(now, nonce);
    bad["iss"] = json!("https://evil.example.com");
    let tok = sign_test_jwt(Some("kid-1"), "RS256", RSA1_PKCS8_B64, &bad);
    assert!(verify_id_token(&tok, &mut cache, &expect, || Ok(Vec::new())).is_err());

    let mut bad = base_claims(now, nonce);
    bad["aud"] = json!("different-client");
    let tok = sign_test_jwt(Some("kid-1"), "RS256", RSA1_PKCS8_B64, &bad);
    assert!(verify_id_token(&tok, &mut cache, &expect, || Ok(Vec::new())).is_err());

    let mut bad = base_claims(now, nonce);
    bad["aud"] = json!(["zedis-web", "another"]);
    bad["azp"] = json!("another");
    let tok = sign_test_jwt(Some("kid-1"), "RS256", RSA1_PKCS8_B64, &bad);
    assert!(verify_id_token(&tok, &mut cache, &expect, || Ok(Vec::new())).is_err());

    let tok = sign_test_jwt(Some("kid-1"), "RS256", RSA1_PKCS8_B64, &base_claims(now, "wrong-nonce"));
    assert!(verify_id_token(&tok, &mut cache, &expect, || Ok(Vec::new())).is_err());
}

#[test]
fn jwks_refreshes_on_unknown_kid_and_respects_cooldown() {
    let now = 1_750_000_000u64;
    let expect = expectations(now, "n1");
    let rotated = sign_test_jwt(Some("kid-2"), "RS256", RSA2_PKCS8_B64, &base_claims(now, "n1"));

    // Cooldown prevents refresh storm right after a recent refresh.
    let mut throttled_cache = JwksCache::with_keys(vec![rsa_jwk("kid-1", RSA1_N, RSA1_E)], Duration::from_secs(60));
    let mut fetches = 0usize;
    let res = verify_id_token(&rotated, &mut throttled_cache, &expect, || {
        fetches += 1;
        Ok(vec![rsa_jwk("kid-2", RSA2_N, RSA2_E)])
    });
    assert!(res.is_err());
    assert_eq!(fetches, 0);

    // Once cooldown has elapsed, unknown kid triggers one refresh and succeeds.
    let mut refreshable_cache = JwksCache::with_keys(vec![rsa_jwk("kid-1", RSA1_N, RSA1_E)], Duration::ZERO);
    let claims = verify_id_token(&rotated, &mut refreshable_cache, &expect, || {
        fetches += 1;
        Ok(vec![rsa_jwk("kid-2", RSA2_N, RSA2_E)])
    })
    .expect("rotated key succeeds after refresh");
    assert_eq!(fetches, 1);
    assert_eq!(claims["email"], "alice@example.com");
}

#[test]
fn pkce_challenge_and_bounded_pending_store_enforce_ttl_limit_and_csrf() {
    // RFC 7636 Appendix B test vector.
    assert_eq!(
        pkce_s256_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
        "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
    );

    let mut store = PendingAuthStore::new(3, Duration::from_secs(300));
    let t0 = Instant::now();
    for i in 0..5 {
        store.insert(
            format!("s{i}"),
            format!("c{i}"),
            format!("n{i}"),
            format!("v{i}"),
            t0 + Duration::from_secs(i),
        );
    }
    assert_eq!(store.entries.len(), 3, "bounded at max_entries");
    assert!(store.entries.contains_key("s4"));
    assert!(!store.entries.contains_key("s0"));

    // Wrong cookie token fails CSRF check and consumes entry (single-use).
    assert!(
        store
            .consume("s4", "wrong-cookie", t0 + Duration::from_secs(10))
            .is_none()
    );
    assert!(store.consume("s4", "c4", t0 + Duration::from_secs(10)).is_none());

    // Valid consumption works once; replay returns None; expired returns None.
    assert!(store.consume("s3", "c3", t0 + Duration::from_secs(10)).is_some());
    assert!(store.consume("s3", "c3", t0 + Duration::from_secs(10)).is_none());
    assert!(store.consume("s2", "c2", t0 + Duration::from_secs(400)).is_none());
}

#[derive(Default)]
struct MockIdpState {
    expected_client_id: String,
    expected_secret: String,
    expected_redirect: String,
    issuer: String,
    kid: String,
    last_challenge: Option<String>,
    nonce: String,
    email: String,
    groups: Vec<String>,
}

async fn spawn_mock_idp(idp: Arc<Mutex<MockIdpState>>) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    idp.lock().expect("lock").issuer = format!("http://{addr}");

    let app = Router::new()
        .route(
            "/.well-known/openid-configuration",
            get({
                let idp = idp.clone();
                move || {
                    let idp = idp.clone();
                    async move {
                        let iss = idp.lock().expect("lock").issuer.clone();
                        Json(json!({
                            "issuer": iss,
                            "authorization_endpoint": format!("{iss}/authorize"),
                            "token_endpoint": format!("{iss}/token"),
                            "jwks_uri": format!("{iss}/jwks"),
                        }))
                    }
                }
            }),
        )
        .route(
            "/jwks",
            get(|| async {
                Json(json!({
                    "keys": [rsa_jwk("kid-1", RSA1_N, RSA1_E)]
                }))
            }),
        )
        .route(
            "/token",
            post({
                let idp = idp.clone();
                move |body: String| {
                    let idp = idp.clone();
                    async move {
                        let form: HashMap<String, String> = body
                            .split('&')
                            .filter_map(|p| p.split_once('='))
                            .map(|(k, v)| (percent_decode(k), percent_decode(v)))
                            .collect();
                        let st = idp.lock().expect("lock");
                        assert_eq!(form.get("grant_type").map(String::as_str), Some("authorization_code"));
                        assert_eq!(form.get("code").map(String::as_str), Some("auth-code-1"));
                        assert_eq!(
                            form.get("client_id").map(String::as_str),
                            Some(st.expected_client_id.as_str())
                        );
                        assert_eq!(
                            form.get("client_secret").map(String::as_str),
                            Some(st.expected_secret.as_str())
                        );
                        assert_eq!(
                            form.get("redirect_uri").map(String::as_str),
                            Some(st.expected_redirect.as_str())
                        );
                        let verifier = form.get("code_verifier").expect("code_verifier");
                        assert_eq!(
                            Some(pkce_s256_challenge(verifier)),
                            st.last_challenge,
                            "PKCE S256 challenge must match code_verifier"
                        );
                        let now = unix_secs_now();
                        let claims = json!({
                            "iss": st.issuer,
                            "sub": "oidc-sub-alice",
                            "aud": st.expected_client_id,
                            "exp": now + 300,
                            "iat": now,
                            "nonce": st.nonce,
                            "email": st.email,
                            "groups": st.groups,
                        });
                        let id_token = sign_test_jwt(Some(&st.kid), "RS256", RSA1_PKCS8_B64, &claims);
                        Json(json!({ "access_token": "at", "id_token": id_token }))
                    }
                }
            }),
        );
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (addr, handle)
}

fn percent_decode(raw: &str) -> String {
    let mut out = Vec::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(val) = u8::from_str_radix(&raw[i + 1..i + 3], 16)
        {
            out.push(val);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_query_params(location: &str) -> HashMap<String, String> {
    location
        .split_once('?')
        .map(|(_, q)| q)
        .unwrap_or("")
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .map(|(k, v)| (percent_decode(k), percent_decode(v)))
        .collect()
}

fn test_state(dir: &std::path::Path, base_path: &str, oidc: Option<Arc<OidcService>>) -> AppState {
    install_crypto_provider();
    disable_keychain();
    AppState {
        accounts: Accounts::in_memory(Vec::new()),
        sessions: crate::session::Sessions::new(),
        logins: auth::Logins::new(),
        audit: Audit::open(&dir.join("audit.log"), false).expect("audit"),
        trusted: None,
        unlocks: crate::policy::Unlocks::new(),
        cookie: auth::CookiePolicy::new(false, base_path),
        base_path: base_path.to_string(),
        web_root: None,
        mcp_calls: crate::mcp::Limiter::new(),
        presence: crate::presence::Presence::new(),
        watches: crate::watch::Watches::new(),
        servers: crate::store::Servers::local(),
        trash: crate::trash::TrashBin::local(dir.join("bridge-trash")),
        metrics: crate::metrics::MetricsHistory::local(dir.join("bridge-metrics")),
        page_data: crate::page_data::PageData::local(dir),
        throttle: auth::Throttle::new(),
        setup: crate::accounts::Setup::in_dir(dir),
        signup: Signup::Off,
        store_probe: None,
        extensions: BridgeExtensions::default(),
        prom_metrics: PromMetrics::default(),
        metrics_access: MetricsAccess::default(),
        oidc,
    }
}

struct HttpReply {
    status: u16,
    location: Option<String>,
    set_cookies: Vec<String>,
    body: String,
}

async fn http_get(url: String, cookie: Option<String>) -> HttpReply {
    tokio::task::spawn_blocking(move || {
        let agent = ureq::Agent::config_builder()
            .max_redirects(0)
            .max_redirects_will_error(false)
            .http_status_as_error(false)
            .build()
            .new_agent();
        let mut req = agent.get(&url);
        if let Some(cookie) = cookie {
            req = req.header("Cookie", &cookie);
        }
        let mut resp = req.call().expect("http get");
        let status = resp.status().as_u16();
        let location = resp
            .headers()
            .get("location")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let set_cookies = resp
            .headers()
            .get_all("set-cookie")
            .iter()
            .filter_map(|v| v.to_str().ok().map(str::to_string))
            .collect();
        let body = resp.body_mut().read_to_string().unwrap_or_default();
        HttpReply {
            status,
            location,
            set_cookies,
            body,
        }
    })
    .await
    .expect("spawn_blocking http_get")
}

async fn spawn_bridge(state: AppState) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind bridge");
    let addr = listener.local_addr().expect("bridge addr");
    let app = crate::api::router(state);
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await;
    });
    (addr, handle)
}

fn cookie_pair_from(reply: &HttpReply) -> String {
    reply
        .set_cookies
        .iter()
        .find(|c| c.starts_with(&format!("{STATE_COOKIE_NAME}=")))
        .expect("state cookie")
        .split(';')
        .next()
        .expect("cookie pair")
        .to_string()
}

#[tokio::test]
async fn end_to_end_pkce_jit_role_sync_and_non_jit_rejection() {
    let dir = std::env::temp_dir().join(format!("zedis-oidc-e2e-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).expect("dir");

    let redirect_url = "https://zedis.example.com/zedis/v1/auth/oidc/callback".to_string();
    let idp_state = Arc::new(Mutex::new(MockIdpState {
        expected_client_id: "zedis-web".to_string(),
        expected_secret: "secret-123".to_string(),
        expected_redirect: redirect_url.clone(),
        kid: "kid-1".to_string(),
        email: "alice@example.com".to_string(),
        groups: vec!["devs".to_string()],
        ..Default::default()
    }));
    let (addr, server_handle) = spawn_mock_idp(idp_state.clone()).await;

    let make_service = |jit: bool| {
        let cfg = OidcConfig::from_settings(&OidcSettings {
            issuer: Some(format!("http://{addr}")),
            client_id: Some("zedis-web".to_string()),
            client_secret: Some("secret-123".to_string()),
            redirect_url: Some(redirect_url.clone()),
            label: Some("Corp SSO".to_string()),
            jit,
            default_role: Some("read_only".to_string()),
            role_map: Some("admins=admin,devs=full".to_string()),
            ..Default::default()
        })
        .expect("config")
        .expect("some");
        OidcService::new(cfg)
    };

    // 1. JIT enabled under `/zedis` base_path.
    let state = test_state(&dir, "/zedis", Some(make_service(true)));
    let (bridge_addr, bridge_handle) = spawn_bridge(state.clone()).await;
    let base_url = format!("http://{bridge_addr}");

    // `/v1/setup` exposes `oidc_label`.
    let setup_res = http_get(format!("{base_url}/zedis/v1/setup"), None).await;
    assert_eq!(setup_res.status, StatusCode::OK.as_u16());
    let setup_json: Value = serde_json::from_str(&setup_res.body).expect("json");
    assert_eq!(setup_json["oidc_label"], "Corp SSO");

    // `/v1/auth/oidc/start` sets Lax state cookie and 302s with PKCE S256.
    let start_res = http_get(format!("{base_url}/zedis/v1/auth/oidc/start"), None).await;
    assert_eq!(start_res.status, StatusCode::FOUND.as_u16());
    let location = start_res.location.as_deref().expect("location");
    let set_cookie = start_res.set_cookies.first().expect("state cookie");
    assert!(set_cookie.contains("SameSite=Lax") && set_cookie.contains("Path=/zedis/"));

    let params = parse_query_params(location);
    assert_eq!(params.get("code_challenge_method").map(String::as_str), Some("S256"));
    let oidc_state = params.get("state").expect("state").clone();
    {
        let mut st = idp_state.lock().expect("lock");
        st.last_challenge = params.get("code_challenge").cloned();
        st.nonce = params.get("nonce").expect("nonce").clone();
    }

    // Wrong cookie CSRF check fails cleanly.
    let bad_cb = http_get(
        format!("{base_url}/zedis/v1/auth/oidc/callback?code=auth-code-1&state={oidc_state}"),
        Some(format!("{STATE_COOKIE_NAME}=forged")),
    )
    .await;
    assert_eq!(bad_cb.status, StatusCode::UNAUTHORIZED.as_u16());

    // Start again for valid end-to-end callback -> JIT Full account.
    let start2 = http_get(format!("{base_url}/zedis/v1/auth/oidc/start"), None).await;
    let loc2 = start2.location.as_deref().expect("loc2");
    let cookie_pair2 = cookie_pair_from(&start2);
    let params2 = parse_query_params(loc2);
    let state2 = params2.get("state").expect("state2").clone();
    {
        let mut st = idp_state.lock().expect("lock");
        st.last_challenge = params2.get("code_challenge").cloned();
        st.nonce = params2.get("nonce").expect("nonce2").clone();
    }

    let cb_res = http_get(
        format!("{base_url}/zedis/v1/auth/oidc/callback?code=auth-code-1&state={state2}"),
        Some(cookie_pair2),
    )
    .await;
    assert_eq!(cb_res.status, StatusCode::FOUND.as_u16());
    assert_eq!(cb_res.location.as_deref(), Some("/zedis/"));
    let session_cookie = cb_res
        .set_cookies
        .iter()
        .find(|c| c.starts_with("zedis_bridge="))
        .expect("session cookie");
    assert!(session_cookie.contains("SameSite=Strict") && session_cookie.contains("HttpOnly"));
    assert!(
        cb_res
            .set_cookies
            .iter()
            .any(|c| c.starts_with(&format!("{STATE_COOKIE_NAME}=;")) && c.contains("Max-Age=0"))
    );

    // Session cookie authenticates `/v1/account` as Full passwordless user.
    let acct_res = http_get(
        format!("{base_url}/zedis/v1/account"),
        Some(session_cookie.split(';').next().expect("pair").to_string()),
    )
    .await;
    assert_eq!(acct_res.status, StatusCode::OK.as_u16());
    let acct_json: Value = serde_json::from_str(&acct_res.body).expect("json");
    assert_eq!(acct_json["name"], "alice@example.com");
    assert_eq!(acct_json["role"], "full");
    assert_eq!(acct_json["has_password"], false);

    // Group update to `admins` promotes existing user to Admin on next OIDC sign-in.
    let start3 = http_get(format!("{base_url}/zedis/v1/auth/oidc/start"), None).await;
    let loc3 = start3.location.as_deref().expect("loc3");
    let pair3 = cookie_pair_from(&start3);
    let p3 = parse_query_params(loc3);
    {
        let mut st = idp_state.lock().expect("lock");
        st.last_challenge = p3.get("code_challenge").cloned();
        st.nonce = p3.get("nonce").expect("nonce3").clone();
        st.groups = vec!["admins".to_string()];
    }
    let res3 = http_get(
        format!(
            "{base_url}/zedis/v1/auth/oidc/callback?code=auth-code-1&state={}",
            p3["state"]
        ),
        Some(pair3.clone()),
    )
    .await;
    assert_eq!(res3.status, StatusCode::FOUND.as_u16());
    assert_eq!(
        state.accounts.view("alice@example.com").expect("alice").role,
        Role::Admin
    );

    // Replay of consumed state fails.
    let replay = http_get(
        format!(
            "{base_url}/zedis/v1/auth/oidc/callback?code=auth-code-1&state={}",
            p3["state"]
        ),
        Some(pair3),
    )
    .await;
    assert_eq!(replay.status, StatusCode::UNAUTHORIZED.as_u16());
    bridge_handle.abort();

    // With JIT off, unknown user is rejected (403) + audited `no_account`.
    let no_jit_state = test_state(&dir, "", Some(make_service(false)));
    let (no_jit_addr, no_jit_handle) = spawn_bridge(no_jit_state).await;
    let no_jit_url = format!("http://{no_jit_addr}");

    let start4 = http_get(format!("{no_jit_url}/v1/auth/oidc/start"), None).await;
    let loc4 = start4.location.as_deref().expect("loc4");
    let pair4 = cookie_pair_from(&start4);
    let p4 = parse_query_params(loc4);
    {
        let mut st = idp_state.lock().expect("lock");
        st.expected_redirect = redirect_url.clone();
        st.last_challenge = p4.get("code_challenge").cloned();
        st.nonce = p4.get("nonce").expect("nonce4").clone();
        st.email = "stranger@example.com".to_string();
    }
    let res4 = http_get(
        format!(
            "{no_jit_url}/v1/auth/oidc/callback?code=auth-code-1&state={}",
            p4["state"]
        ),
        Some(pair4),
    )
    .await;
    assert_eq!(res4.status, StatusCode::FORBIDDEN.as_u16());

    let log = std::fs::read_to_string(dir.join("audit.log")).expect("audit log");
    assert!(log.contains("\"account_registered\""), "{log}");
    assert!(log.contains("\"account_updated\""), "{log}");
    assert!(log.contains("\"no_account\""), "{log}");
    assert!(log.contains("\"login\""), "{log}");

    no_jit_handle.abort();
    server_handle.abort();
    let _ = std::fs::remove_dir_all(&dir);
}
