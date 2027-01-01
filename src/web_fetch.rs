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

//! Same-origin GET of static files the wasm does not embed.
//!
//! Locales, JetBrains Mono, `commands.json` and CONFIG help stay out of
//! `zedis_web_bg.wasm` (no zstd inflater on this target) and live next to
//! the kit icons on the bridge. [`set_origin`] is called once from the web
//! entry; everything else is a relative path from that origin.

use futures::AsyncReadExt as _;
use gpui::App;
use gpui::http_client::{AsyncBody, HttpClient, http::Request};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

static ORIGIN: OnceLock<String> = OnceLock::new();
static REVS: OnceLock<HashMap<String, String>> = OnceLock::new();

/// `{origin}` with no trailing slash. The same value the kit uses for icons.
pub fn set_origin(origin: impl Into<String>) {
    let origin = origin.into().trim_end_matches('/').to_string();
    let _ = ORIGIN.set(origin);
}

/// Asset manifest mapping logical paths (`"fonts/JetBrainsMono-Regular.ttf"`)
/// to physical fingerprinted paths (`"fonts/JetBrainsMono-Regular.<hex>.ttf"`).
/// When empty (dev builds), `url_for` falls back to the un-fingerprinted path.
pub fn set_revs(json: &str) {
    let Ok(map) = serde_json::from_str::<HashMap<String, String>>(json) else {
        tracing::warn!("asset manifest could not be parsed; fetches go un-fingerprinted");
        return;
    };
    let _ = REVS.set(map);
}

fn url_for_with(origin: &str, path: &str, revs: Option<&HashMap<String, String>>) -> String {
    let clean = path.trim_start_matches('/');
    match revs.and_then(|map| map.get(clean)) {
        Some(mapped) => format!("{origin}/{mapped}"),
        None => format!("{origin}/{clean}"),
    }
}

fn url_for(origin: &str, path: &str) -> String {
    url_for_with(origin, path, REVS.get())
}

/// Base endpoint for `gpui_kit::assets::Assets::new`, which fetches
/// `{endpoint}/assets/icons/<name>.svg`.
///
/// Appends the manifest's `"assets/icons"` prefix (`"kit.<12-hex>"`) in release
/// builds so icon requests carry a content hash and receive `immutable` caching;
/// falls back to `{origin}` in un-fingerprinted dev builds.
pub fn icons_endpoint(origin: &str) -> String {
    icons_endpoint_with(origin, REVS.get())
}

fn icons_endpoint_with(origin: &str, revs: Option<&HashMap<String, String>>) -> String {
    let base = origin.trim_end_matches('/');
    match revs
        .and_then(|map| map.get("assets/icons"))
        .map(|prefix| prefix.trim_matches('/'))
        .filter(|prefix| !prefix.is_empty())
    {
        Some(prefix) => format!("{base}/{prefix}"),
        None => base.to_string(),
    }
}

/// GET `{origin}/{path}` and hand the bytes to `on_done` on the main thread.
///
/// `None` if the origin was never set, the request failed, or the status was
/// not success. The caller decides whether that is worth retrying.
pub fn get_bytes(cx: &App, path: &str, on_done: impl FnOnce(&mut App, Option<Vec<u8>>) + Send + 'static) {
    let url = match ORIGIN.get() {
        Some(origin) => url_for(origin, path),
        None => {
            tracing::warn!(path, "static-file origin was not set");
            cx.spawn(async move |cx| {
                let _ = cx.update(|cx| on_done(cx, None));
            })
            .detach();
            return;
        }
    };
    let client = cx.http_client();
    cx.spawn(async move |cx| {
        let bytes = get_bytes_async(client, url).await;
        let _ = cx.update(|cx| on_done(cx, bytes));
    })
    .detach();
}

pub(crate) async fn get_bytes_async(client: Arc<dyn HttpClient>, url: String) -> Option<Vec<u8>> {
    let request = Request::builder()
        .method("GET")
        .uri(&url)
        .body(AsyncBody::from(String::new()))
        .ok()?;
    let mut response = client.send(request).await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    let mut bytes = Vec::new();
    response.body_mut().read_to_end(&mut bytes).await.ok()?;
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::{icons_endpoint_with, url_for_with};
    use std::collections::HashMap;

    #[test]
    fn resolves_manifest_paths_and_falls_back_to_logical_path() {
        let revs = HashMap::from([
            (
                "fonts/JetBrainsMono-Regular.ttf".to_string(),
                "fonts/JetBrainsMono-Regular.0123456789ab.ttf".to_string(),
            ),
            (
                "assets/commands.json".to_string(),
                "assets/commands.fedcba987654.json".to_string(),
            ),
        ]);

        assert_eq!(
            url_for_with(
                "https://example.com/zedis",
                "fonts/JetBrainsMono-Regular.ttf",
                Some(&revs)
            ),
            "https://example.com/zedis/fonts/JetBrainsMono-Regular.0123456789ab.ttf"
        );
        assert_eq!(
            url_for_with("https://example.com/zedis", "/assets/commands.json", Some(&revs)),
            "https://example.com/zedis/assets/commands.fedcba987654.json"
        );
        assert_eq!(
            url_for_with("https://example.com/zedis", "/locales/en.toml", Some(&revs)),
            "https://example.com/zedis/locales/en.toml"
        );
        assert_eq!(
            url_for_with("https://example.com", "fonts/JetBrainsMono-Regular.ttf", None),
            "https://example.com/fonts/JetBrainsMono-Regular.ttf"
        );
    }

    #[test]
    fn resolves_icons_endpoint_with_or_without_manifest_prefix() {
        let revs = HashMap::from([("assets/icons".to_string(), "kit.0123456789ab".to_string())]);
        assert_eq!(
            icons_endpoint_with("https://zedis.vicanso.dev", Some(&revs)),
            "https://zedis.vicanso.dev/kit.0123456789ab"
        );
        assert_eq!(
            icons_endpoint_with("https://example.com/zedis/", Some(&revs)),
            "https://example.com/zedis/kit.0123456789ab"
        );

        let empty = HashMap::new();
        assert_eq!(
            icons_endpoint_with("https://example.com/zedis/", Some(&empty)),
            "https://example.com/zedis"
        );
        assert_eq!(
            icons_endpoint_with("https://zedis.vicanso.dev/", None),
            "https://zedis.vicanso.dev"
        );
    }
}
