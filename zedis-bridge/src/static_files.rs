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

//! Serving the web build from the bridge itself.
//!
//! Same origin is the point. With the page and the API on one origin there is
//! no CORS to configure, and the login cookie's `SameSite=Strict` keeps
//! working — a cookie that had to travel cross-site could not be `Strict`, and
//! the protection it gives against another site driving the API would be gone.
//!
//! The page is compiled into the binary ([`WebBuild`]), so a deployment is
//! one file. `--static <dir>` serves a directory instead — a rebuilt bundle
//! without recompiling the bridge — and only then does the bridge touch the
//! filesystem for a request.

use flate2::read::GzDecoder;
use rust_embed::RustEmbed;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

/// The web build, compiled in from `zedis-web/www`.
///
/// A release build carries the page. A debug build reads the directory from
/// disk on every request instead (rust-embed's behaviour without
/// `debug-embed`), which is what `make web-serve` wants: `make web-bundle`
/// then refreshes the page with no rebuild of the bridge. `build.rs` refuses
/// a release build whose fingerprinted bundle in `www/wasm` is missing,
/// because rust-embed would happily embed the directory without it.
///
/// Raw, not compressed: the compressing variant inflates the module on every
/// `get`, while a raw embed serves it from the binary's own read-only pages
/// with no copy at all (see the manifest for the feature-unification caveat).
#[derive(RustEmbed)]
#[folder = "../zedis-web/www"]
// wasm-pack's typings and package manifest are for an npm consumer, which
// the page is not; the `.gitignore` in the wasm directory is ours.
#[exclude = "wasm/*.d.ts"]
#[exclude = "wasm/package.json"]
#[exclude = "wasm/.gitignore"]
// The module is stored compressed and only compressed (`.gz` always, `.br`
// from a release bundle): every browser accepts gzip, so the raw 20 MB is
// never what is sent, and leaving it out makes the binary smaller than the
// module it serves. A caller that accepts neither gets it inflated on the
// way out ([`negotiate`]).
#[exclude = "wasm/*.wasm"]
pub struct WebBuild;

/// How the body that answers a request is stored.
#[derive(Debug, PartialEq, Eq)]
pub enum Representation {
    /// The file under `key`, sent as it is and labelled `encoding`.
    Stored {
        key: String,
        encoding: Option<&'static str>,
    },
    /// Only the gzip under `key` exists and the caller accepts no coding that
    /// is stored: inflate it on the way out. The rare path — `curl` without
    /// `--compressed` — and the price of not storing the module raw.
    Inflated { key: String },
}

/// Parses an `Accept-Encoding` header for `coding`'s `q` weight (`0.0..=1.0`).
///
/// Returns `Some(q)` when `coding` or `*` matches a valid entry (`Some(0.0)`
/// means explicitly refused), or `None` when the header does not mention it.
pub fn coding_weight(accept_encoding: &str, coding: &str) -> Option<f32> {
    let mut exact: Option<f32> = None;
    let mut wildcard: Option<f32> = None;

    for part in accept_encoding.split(',') {
        let mut pieces = part.split(';');
        let name = pieces.next().unwrap_or_default().trim();
        if name.is_empty() {
            continue;
        }
        let mut q = Some(1.0_f32);
        for param in pieces {
            let trimmed = param.trim();
            if let Some(raw_q) = trimmed
                .strip_prefix("q=")
                .or_else(|| trimmed.strip_prefix("Q="))
                .or_else(|| {
                    trimmed
                        .split_once('=')
                        .filter(|(k, _)| k.trim().eq_ignore_ascii_case("q"))
                        .map(|(_, v)| v)
                })
            {
                let parsed = raw_q.trim().parse::<f32>().ok().filter(|v| (0.0..=1.0).contains(v));
                q = parsed;
            }
        }
        let Some(weight) = q else {
            continue;
        };
        if name.eq_ignore_ascii_case(coding) {
            exact = Some(exact.map_or(weight, |prev| prev.max(weight)));
        } else if name == "*" {
            wildcard = Some(wildcard.map_or(weight, |prev| prev.max(weight)));
        }
    }

    exact.or(wildcard)
}

/// Which stored file answers a request for `key`, given what the caller
/// accepts and what exists (`has`): selects by highest `Accept-Encoding`
/// `q` weight with `br > gzip > identity` tie-breaking, falling back to
/// inflating `.gz` when the raw module is not stored.
pub fn negotiate(key: &str, accept_encoding: &str, has: impl Fn(&str) -> bool) -> Option<Representation> {
    let br_key = format!("{key}.br");
    let gz_key = format!("{key}.gz");
    let br_q = if has(&br_key) {
        coding_weight(accept_encoding, "br").unwrap_or(0.0)
    } else {
        0.0
    };
    let gz_q = if has(&gz_key) {
        coding_weight(accept_encoding, "gzip").unwrap_or(0.0)
    } else {
        0.0
    };
    let identity_explicit = coding_weight(accept_encoding, "identity");
    let identity_allowed = identity_explicit.unwrap_or(1.0) > 0.0;

    let best_compressed = match (br_q > 0.0, gz_q > 0.0) {
        (true, true) => {
            if br_q >= gz_q {
                Some((br_key, "br", br_q))
            } else {
                Some((gz_key.clone(), "gzip", gz_q))
            }
        }
        (true, false) => Some((br_key, "br", br_q)),
        (false, true) => Some((gz_key.clone(), "gzip", gz_q)),
        (false, false) => None,
    };

    if let Some((stored_key, encoding, comp_q)) = best_compressed {
        // Honour an explicit `identity;q=...` only when strictly higher than
        // every acceptable stored compressed coding.
        if let Some(id_q) = identity_explicit
            && id_q > comp_q
            && has(key)
        {
            return Some(Representation::Stored {
                key: key.to_string(),
                encoding: None,
            });
        }
        return Some(Representation::Stored {
            key: stored_key,
            encoding: Some(encoding),
        });
    }

    if !identity_allowed {
        return None;
    }

    if has(key) {
        return Some(Representation::Stored {
            key: key.to_string(),
            encoding: None,
        });
    }
    has(&gz_key).then_some(Representation::Inflated { key: gz_key })
}

/// The gzip in `bytes`, inflated.
pub fn inflate(bytes: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut out = Vec::new();
    GzDecoder::new(bytes).read_to_end(&mut out)?;
    Ok(out)
}

/// Reads the RFC 1952 `ISIZE` trailer (uncompressed length mod 2^32) from a
/// `.gz` payload in O(1) without inflating it.
pub fn gzip_uncompressed_len(gz_bytes: &[u8]) -> Option<u32> {
    if gz_bytes.len() < 18 || gz_bytes[0] != 0x1f || gz_bytes[1] != 0x8b {
        return None;
    }
    let tail = gz_bytes.get(gz_bytes.len() - 4..)?;
    let len = u32::from_le_bytes(tail.try_into().ok()?);
    (len > 0).then_some(len)
}

/// A strong validator for `bytes` as they will be sent.
pub fn etag(hash: [u8; 32]) -> String {
    let hex: String = hash[..16].iter().map(|b| format!("{b:02x}")).collect();
    format!("\"{hex}\"")
}

/// [`etag`] for bytes that carry no precomputed hash (a file off disk, or an
/// inflated body).
pub fn etag_of(bytes: &[u8]) -> String {
    etag(Sha256::digest(bytes).into())
}

/// The page, whose asset manifest is filled in as it is served ([`with_asset_map`]).
pub const PAGE: &str = "index.html";

/// The asset manifest generated by `scripts/web-bundle.sh`.
pub const MANIFEST: &str = "wasm/asset-manifest.json";

/// The markers the page keeps its asset map between: `{}` as written, the
/// map as served.
const MAP_START: &str = "/*ASSET_REV*/";
const MAP_END: &str = "/*/ASSET_REV*/";

/// Parses `wasm/asset-manifest.json` bytes into an ordered map (`{}` on invalid JSON).
pub fn parse_asset_manifest(bytes: &[u8]) -> BTreeMap<String, String> {
    serde_json::from_slice(bytes).unwrap_or_default()
}

/// The embedded build's asset manifest from `wasm/asset-manifest.json`.
pub fn embedded_asset_map() -> BTreeMap<String, String> {
    WebBuild::get(MANIFEST)
        .map(|file| parse_asset_manifest(file.data.as_ref()))
        .unwrap_or_default()
}

/// `--static <dir>`'s asset manifest from `<root>/wasm/asset-manifest.json`.
pub fn directory_asset_map(root: &Path) -> BTreeMap<String, String> {
    let Some(path) = resolve(root, MANIFEST) else {
        return BTreeMap::new();
    };
    let Ok(bytes) = std::fs::read(path) else {
        return BTreeMap::new();
    };
    parse_asset_manifest(&bytes)
}

/// `html` with `map` between its markers, as the page reads it; unchanged
/// when it has no markers.
pub fn with_asset_map(html: &[u8], map: &BTreeMap<String, String>) -> Vec<u8> {
    let text = String::from_utf8_lossy(html);
    let Some(start) = text.find(MAP_START).map(|at| at + MAP_START.len()) else {
        return html.to_vec();
    };
    let Some(end) = text[start..].find(MAP_END).map(|at| start + at) else {
        return html.to_vec();
    };
    let json = serde_json::to_string(map).unwrap_or_else(|_| "{}".to_string());
    format!("{}{json}{}", &text[..start], &text[end..]).into_bytes()
}

fn is_12_hex(hash: &str) -> bool {
    hash.len() == 12 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Returns `true` when `key` carries a 12-hex content fingerprint either on its
/// filename (`<stem>.<12-hex>.<ext>`) or on a parent directory segment
/// (`<stem>.<12-hex>/…`, such as `kit.<12-hex>/assets/icons/chevron-left.svg`).
pub fn has_fingerprint(key: &str) -> bool {
    let mut segments = key.rsplit('/');
    let Some(file) = segments.next() else {
        return false;
    };
    if file.is_empty() {
        return false;
    }
    let file_fingerprinted = file
        .rsplit_once('.')
        .filter(|(_, ext)| !ext.is_empty())
        .and_then(|(rest, _)| rest.rsplit_once('.'))
        .is_some_and(|(stem, hash)| !stem.is_empty() && is_12_hex(hash));
    if file_fingerprinted {
        return true;
    }
    segments.any(|dir| {
        dir.rsplit_once('.')
            .is_some_and(|(stem, hash)| !stem.is_empty() && is_12_hex(hash))
    })
}

/// Cache policy for a static-file key.
///
/// `index.html`, `wasm/asset-manifest.json`, and un-fingerprinted assets (dev
/// bundles, un-versioned kit icons) stay `no-cache` so updates are seen immediately.
/// Files with a `<stem>.<12-hex>.<ext>` filename fingerprint or a
/// `<stem>.<12-hex>/…` directory prefix are immutable for a year.
pub fn cache_control_for_key(key: &str) -> &'static str {
    if key == PAGE || key == MANIFEST || !has_fingerprint(key) {
        "no-cache"
    } else {
        "public, max-age=31536000, immutable"
    }
}

/// Whether an `If-None-Match` header names `etag`.
pub fn matches_etag(if_none_match: Option<&str>, etag: &str) -> bool {
    if_none_match.is_some_and(|header| {
        header
            .split(',')
            .map(str::trim)
            .any(|candidate| candidate == "*" || candidate.trim_start_matches("W/") == etag)
    })
}

/// The relative key rust-embed (and the negotiation above) names a request
/// path by, or `None` if the path could climb out.
pub fn request_key(request_path: &str) -> Option<String> {
    safe_relative(request_path).map(|relative| embed_key(&relative))
}

/// Whether the embedded build holds `key`. By name, not by `get`: in a debug
/// build `get` reads the file, and this is asked up to three times a request.
pub fn embedded_has(key: &str) -> bool {
    WebBuild::iter().any(|name| name == key)
}

/// rust-embed keys a file by its `/`-separated relative path whatever the
/// host's separator is; a `PathBuf` on Windows would say `\`.
fn embed_key(relative: &Path) -> String {
    relative
        .components()
        .filter_map(|c| c.as_os_str().to_str())
        .collect::<Vec<_>>()
        .join("/")
}

/// The `Content-Type` for a file the browser is about to use.
///
/// `.wasm` is the one that must be right rather than merely plausible:
/// `WebAssembly.instantiateStreaming` refuses anything but `application/wasm`
/// and the page then fails to start with a message about the MIME type.
pub fn content_type(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or_default() {
        "wasm" => "application/wasm",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "html" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "ico" => "image/vnd.microsoft.icon",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// The request path as a relative path under the web root, or `None` if it
/// could escape.
///
/// Rejects rather than sanitises. A `..` that is stripped out silently turns
/// one caller's mistake into a different file being served, while a refusal is
/// a 404 the caller can see. Absolute paths, `..`, Windows prefixes and NUL
/// are all refused; the canonical check in [`resolve`] is the second line,
/// because a symlink inside the root can still point outside it.
pub fn safe_relative(request_path: &str) -> Option<PathBuf> {
    let trimmed = request_path.trim_start_matches('/');
    let trimmed = if trimmed.is_empty() { "index.html" } else { trimmed };
    if trimmed.contains('\0') {
        return None;
    }
    let candidate = Path::new(trimmed);
    let mut safe = PathBuf::new();
    for component in candidate.components() {
        match component {
            Component::Normal(part) => safe.push(part),
            // Harmless, and dropping it changes nothing about which file is named.
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    (!safe.as_os_str().is_empty()).then_some(safe)
}

/// The file `request_path` names inside `root`, if it is one.
///
/// Both sides are canonicalised before they are compared, so a symlink that
/// leaves the root is refused even though its literal path looked contained.
pub fn resolve(root: &Path, request_path: &str) -> Option<PathBuf> {
    let relative = safe_relative(request_path)?;
    let root = root.canonicalize().ok()?;
    let full = root.join(relative).canonicalize().ok()?;
    full.starts_with(&root).then_some(full)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_root_is_the_index() {
        assert_eq!(safe_relative("/"), Some(PathBuf::from("index.html")));
        assert_eq!(safe_relative(""), Some(PathBuf::from("index.html")));
    }

    #[test]
    fn an_ordinary_asset_passes_through() {
        assert_eq!(safe_relative("/zedis_bg.wasm"), Some(PathBuf::from("zedis_bg.wasm")));
        assert_eq!(
            safe_relative("/assets/icons/search.svg"),
            Some(PathBuf::from("assets/icons/search.svg"))
        );
        assert_eq!(safe_relative("/./app.js"), Some(PathBuf::from("app.js")));
    }

    #[test]
    fn nothing_may_climb_out_of_the_root() {
        for attempt in [
            "/../etc/passwd",
            "/assets/../../etc/passwd",
            "..",
            "/a/b/../../../c",
            "//../x",
        ] {
            assert_eq!(safe_relative(attempt), None, "{attempt:?} must be refused");
        }
    }

    #[test]
    fn an_absolute_path_is_not_a_request_path() {
        // After the leading slashes come off, anything still rooted is a
        // caller trying something, not a relative asset.
        assert_eq!(safe_relative("/\0evil"), None);
    }

    #[test]
    fn parses_asset_manifest_safely() {
        let json = br#"{
            "wasm/zedis_web.js": "wasm/zedis_web.0123456789ab.js",
            "wasm/zedis_web_bg.wasm": "wasm/zedis_web_bg.fedcba987654.wasm"
        }"#;
        let map = parse_asset_manifest(json);
        assert_eq!(map["wasm/zedis_web.js"], "wasm/zedis_web.0123456789ab.js");
        assert_eq!(map["wasm/zedis_web_bg.wasm"], "wasm/zedis_web_bg.fedcba987654.wasm");
        assert!(parse_asset_manifest(b"{}").is_empty());
        assert!(parse_asset_manifest(b"not-json").is_empty());
    }

    #[test]
    fn the_page_gets_its_map_between_its_markers() {
        let map = BTreeMap::from([(
            "fonts/IBMPlexSans.ttf".to_string(),
            "fonts/IBMPlexSans.0123456789ab.ttf".to_string(),
        )]);
        let page = b"<script>let ASSET_REV = /*ASSET_REV*/{}/*/ASSET_REV*/;</script>";
        assert_eq!(
            String::from_utf8(with_asset_map(page, &map)).expect("utf-8"),
            r#"<script>let ASSET_REV = /*ASSET_REV*/{"fonts/IBMPlexSans.ttf":"fonts/IBMPlexSans.0123456789ab.ttf"}/*/ASSET_REV*/;</script>"#
        );
        assert_eq!(with_asset_map(b"<p>no map</p>", &map), b"<p>no map</p>");
        // The page as written carries an empty map: nothing built is in it.
        let written =
            std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../zedis-web/www/index.html"))
                .expect("the page");
        assert!(written.contains("/*ASSET_REV*/{}/*/ASSET_REV*/"));
    }

    #[test]
    fn wasm_gets_the_type_the_browser_insists_on() {
        assert_eq!(content_type(Path::new("a/zedis_bg.wasm")), "application/wasm");
        assert_eq!(content_type(Path::new("app.js")), "text/javascript; charset=utf-8");
        assert_eq!(content_type(Path::new("index.html")), "text/html; charset=utf-8");
        assert_eq!(content_type(Path::new("f.woff2")), "font/woff2");
        assert_eq!(content_type(Path::new("noextension")), "application/octet-stream");
    }

    #[test]
    fn the_embedded_build_serves_the_page_and_nothing_beside_it() {
        let key = request_key("/").expect("the root is the index");
        assert_eq!(key, "index.html");
        assert_eq!(content_type(Path::new(&key)), "text/html; charset=utf-8");
        let index = WebBuild::get(&key).expect("index.html is checked in");
        assert!(
            std::str::from_utf8(&index.data)
                .expect("html")
                .contains("<title>Zedis</title>")
        );
        let html = std::str::from_utf8(&index.data).expect("utf-8 html");
        assert!(html.contains("id=\"register-to-login\""));
        assert!(html.contains("html.app-running, html.app-running body"));
        assert!(html.contains("overflow-y: auto"));
        assert!(html.contains("zedis:zedis.toml"));
        assert!(html.contains("./assets/icon-light.png"));
        assert!(html.contains("./assets/icon.png"));
        assert!(!html.contains("src=\"/"));
        assert!(!html.contains("href=\"/"));
        assert!(embedded_has("fonts/OFL.txt"), "the font's licence ships with the font");
        assert_eq!(request_key("/../Cargo.toml"), None, "nothing outside www");
        assert!(!embedded_has("missing.html"));
        assert!(
            !embedded_has("wasm/package.json"),
            "excluded, whether or not wasm-pack has written it"
        );
        assert!(
            WebBuild::iter().all(|name| !name.ends_with(".wasm")),
            "raw .wasm modules are excluded so only .gz/.br are embedded"
        );
        assert_eq!(embed_key(Path::new("assets/icons/x.svg")), "assets/icons/x.svg");
    }

    #[test]
    fn the_best_stored_coding_the_caller_accepts_is_chosen_by_q_weight() {
        let stored = ["wasm/app.wasm.br", "wasm/app.wasm.gz", "app.js", "app.js.gz"];
        let has = |key: &str| stored.contains(&key);
        let pick = |key: &str, accept: &str| negotiate(key, accept, has);
        let stored_as = |key: &str, encoding| {
            Some(Representation::Stored {
                key: key.to_string(),
                encoding,
            })
        };

        // Tie on q=1.0 prefers br over gzip.
        assert_eq!(
            pick("wasm/app.wasm", "gzip, deflate, br, zstd"),
            stored_as("wasm/app.wasm.br", Some("br"))
        );
        // Higher q-weight wins even if br is also acceptable.
        assert_eq!(
            pick("wasm/app.wasm", "gzip;q=1.0, br;q=0.5"),
            stored_as("wasm/app.wasm.gz", Some("gzip"))
        );
        // Plain http to a remote host: no br on offer.
        assert_eq!(
            pick("wasm/app.wasm", "gzip, deflate"),
            stored_as("wasm/app.wasm.gz", Some("gzip"))
        );
        assert_eq!(
            pick("wasm/app.wasm", "br;q=0, gzip"),
            stored_as("wasm/app.wasm.gz", Some("gzip")),
            "q=0 is a refusal"
        );
        // Explicit identity preference beats lower-q compressed when raw exists.
        assert_eq!(pick("app.js", "identity;q=1.0, gzip;q=0.5"), stored_as("app.js", None));
        // The module is never stored raw, so a caller that accepts nothing gets it inflated.
        assert_eq!(
            pick("wasm/app.wasm", ""),
            Some(Representation::Inflated {
                key: "wasm/app.wasm.gz".to_string()
            })
        );
        assert_eq!(pick("wasm/app.wasm", "identity;q=0"), None);
        // A file that is stored raw is sent raw to such a caller, and compressed to the rest.
        assert_eq!(pick("app.js", ""), stored_as("app.js", None));
        assert_eq!(pick("app.js", "gzip"), stored_as("app.js.gz", Some("gzip")));
        assert_eq!(pick("app.js", "br"), stored_as("app.js", None), "no .br stored for it");
        assert_eq!(pick("missing.html", "gzip, br"), None);
    }

    #[test]
    fn an_inflated_body_and_isize_header_match_the_original() {
        use flate2::{Compression, write::GzEncoder};
        use std::io::Write;
        let original = b"\0asm the module, more or less".repeat(50);
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&original).expect("gzip");
        let gz = encoder.finish().expect("gzip");
        assert_eq!(inflate(&gz).expect("inflate"), original);
        assert_eq!(gzip_uncompressed_len(&gz), Some(original.len() as u32));
        assert_eq!(gzip_uncompressed_len(b"not-gzip"), None);

        let tag = etag_of(&original);
        assert!(tag.starts_with('"') && tag.ends_with('"') && tag.len() == 34, "{tag}");
        assert_ne!(tag, etag_of(&gz), "each coding is its own representation");
        assert!(matches_etag(Some(&tag), &tag));
        assert!(
            matches_etag(Some(&format!("\"other\", W/{tag}")), &tag),
            "a list, and a weak match"
        );
        assert!(matches_etag(Some("*"), &tag));
        assert!(!matches_etag(Some("\"stale\""), &tag));
        assert!(!matches_etag(None, &tag));
    }

    #[test]
    fn fingerprinted_keys_are_immutable_and_entrypoints_are_no_cache() {
        assert_eq!(cache_control_for_key("index.html"), "no-cache");
        assert_eq!(cache_control_for_key("wasm/asset-manifest.json"), "no-cache");
        assert_eq!(cache_control_for_key("wasm/zedis_web_bg.wasm"), "no-cache");
        assert_eq!(cache_control_for_key("assets/icons/search.svg"), "no-cache");
        assert_eq!(
            cache_control_for_key("kit.short/assets/icons/chevron-left.svg"),
            "no-cache"
        );
        assert_eq!(
            cache_control_for_key("kit.0123456789AZ/assets/icons/chevron-left.svg"),
            "no-cache"
        );
        assert_eq!(cache_control_for_key("kit.a1b2c3d4e5f6"), "no-cache");
        assert_eq!(cache_control_for_key("kit.a1b2c3d4e5f6/"), "no-cache");
        assert_eq!(cache_control_for_key("fonts/IBMPlexSans.short.ttf"), "no-cache");
        assert_eq!(cache_control_for_key("fonts/IBMPlexSans.0123456789AZ.ttf"), "no-cache");

        for immutable in [
            "wasm/zedis_web_bg.a1b2c3d4e5f6.wasm",
            "wasm/zedis_web.0123456789ab.js",
            "fonts/JetBrainsMono-Regular.abcdef123456.ttf",
            "locales/zh-TW.112233445566.toml",
            "assets/config_docs/zh.001122334455.json",
            "kit.a1b2c3d4e5f6/assets/icons/chevron-left.svg",
        ] {
            assert_eq!(
                cache_control_for_key(immutable),
                "public, max-age=31536000, immutable",
                "{immutable} should be immutable"
            );
        }
    }

    #[test]
    fn resolve_refuses_what_is_not_under_the_root() {
        let dir = std::env::temp_dir().join(format!("zedis-static-{}", std::process::id()));
        let web = dir.join("web");
        std::fs::create_dir_all(&web).expect("mkdir");
        std::fs::write(web.join("index.html"), b"hi").expect("write");
        std::fs::write(dir.join("secret.txt"), b"no").expect("write");

        assert!(resolve(&web, "/index.html").is_some());
        assert!(resolve(&web, "/").is_some(), "the root serves the index");
        assert!(resolve(&web, "/../secret.txt").is_none(), "must not climb out");
        assert!(
            resolve(&web, "/missing.html").is_none(),
            "a missing file is not resolved"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
