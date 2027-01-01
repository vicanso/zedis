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

//! A release build embeds `zedis-web/www`, so the fingerprinted release bundle
//! has to be built first.
//!
//! `cargo build --release -p zedis-bridge` on a tree where `make web-release`
//! has not run would otherwise embed a `www/` without its module (or with a
//! dev bundle) and ship a bridge whose page cannot start — silently, because
//! rust-embed embeds whatever the directory holds. A debug build reads the
//! directory at run time and is left alone: `make web-serve` may come before
//! `make web-bundle`.

use std::env;
use std::fs;
use std::path::Path;

fn manifest_value(json: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let key_at = json.find(&needle)?;
    let after_key = &json[key_at + needle.len()..];
    let colon_at = after_key.find(':')?;
    let after_colon = after_key[colon_at + 1..].trim_start();
    let rest = after_colon.strip_prefix('"')?;
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

fn has_12_hex_fingerprint(path: &str) -> bool {
    let Some(file) = path.rsplit('/').next() else {
        return false;
    };
    let Some((rest, ext)) = file.rsplit_once('.') else {
        return false;
    };
    let Some((stem, hash)) = rest.rsplit_once('.') else {
        return false;
    };
    !stem.is_empty()
        && !ext.is_empty()
        && hash.len() == 12
        && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn has_12_hex_dir_fingerprint(path: &str) -> bool {
    let Some((stem, hash)) = path.rsplit_once('.') else {
        return false;
    };
    !stem.is_empty()
        && !stem.contains('/')
        && hash.len() == 12
        && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn main() {
    let www = Path::new(env!("CARGO_MANIFEST_DIR")).join("../zedis-web/www");
    let manifest_path = www.join("wasm/asset-manifest.json");
    println!("cargo:rerun-if-changed={}", manifest_path.display());

    if env::var("PROFILE").as_deref() != Ok("release") {
        return;
    }

    let manifest_text = fs::read_to_string(&manifest_path).unwrap_or_else(|err| {
        panic!(
            "zedis-bridge embeds zedis-web/www, and {} could not be read ({err}): \
             run `make web-release` first (`make web-dist` does), or build the bridge in a debug profile",
            manifest_path.display()
        )
    });

    let wasm_rel = manifest_value(&manifest_text, "wasm/zedis_web_bg.wasm").unwrap_or_else(|| {
        panic!(
            "{} is missing \"wasm/zedis_web_bg.wasm\": run `make web-release` first",
            manifest_path.display()
        )
    });
    let js_rel = manifest_value(&manifest_text, "wasm/zedis_web.js").unwrap_or_else(|| {
        panic!(
            "{} is missing \"wasm/zedis_web.js\": run `make web-release` first",
            manifest_path.display()
        )
    });
    let icons_rel = manifest_value(&manifest_text, "assets/icons").unwrap_or_else(|| {
        panic!(
            "{} is missing \"assets/icons\": run `make web-release` first",
            manifest_path.display()
        )
    });

    if !has_12_hex_fingerprint(&wasm_rel) || !has_12_hex_fingerprint(&js_rel) || !has_12_hex_dir_fingerprint(&icons_rel)
    {
        panic!(
            "{} must reference fingerprinted release assets (got wasm={wasm_rel:?}, js={js_rel:?}, icons={icons_rel:?}): \
             run `make web-release` first",
            manifest_path.display()
        );
    }

    let icons_dir = www.join(&icons_rel).join("assets/icons");
    println!("cargo:rerun-if-changed={}", icons_dir.display());
    assert!(
        icons_dir.is_dir(),
        "release web icons directory {} listed in {} is missing: run `make web-release` first",
        icons_dir.display(),
        manifest_path.display()
    );

    for rel in [
        format!("{wasm_rel}.gz"),
        format!("{wasm_rel}.br"),
        js_rel.clone(),
        format!("{js_rel}.gz"),
        format!("{js_rel}.br"),
    ] {
        let full = www.join(&rel);
        println!("cargo:rerun-if-changed={}", full.display());
        assert!(
            full.is_file(),
            "release web artifact {} listed in {} is missing: run `make web-release` first",
            full.display(),
            manifest_path.display()
        );
    }
}
