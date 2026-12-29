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

//! Runtime i18n backend.
//!
//! The `i18n!` macro is pointed at the empty `locales_stub/` directory so it
//! embeds no translations at compile time — that codegen would otherwise be
//! ~600KiB of `_RUST_I18N_BACKEND` map-insertion instructions (the single
//! largest function in the binary). The real `locales/*.toml` are served by
//! [`LazyLocaleBackend`], which parses **one locale at a time, on first
//! lookup**: a user running in `zh` never pays for the other seven (the `en`
//! fallback is parsed only if a key actually misses).
//!
//! On the desktop the files are rust-embedded (compressed in release). In the
//! browser they are not: a wasm has no zstd inflater, so embedding them would
//! put ~1 MiB of TOML into `zedis_web_bg.wasm`. The page fetches
//! `/locales/<lang>.toml` from the bridge instead (same origin as the kit
//! icons), installs the bytes before the first frame, and fetches another
//! file if the user switches language. `t!` stays synchronous either way.
//!
//! The TOML -> flat-key transformation mirrors rust-i18n's own `flatten_keys`
//! / v1 parsing (`rust-i18n-support`), so existing `t!("section.key")` lookups
//! resolve identically. The project's locale files are all v1 (filename is the
//! locale, no `_version` field) with string leaves nested one level, but the
//! scalar arms below are kept for parity with upstream.

use rust_i18n::Backend;
use serde_json::Value;
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::OnceLock;

#[cfg(not(target_family = "wasm"))]
use rust_embed::RustEmbed;

// The browser's arm: the files arrive over HTTP and are kept in a map of
// their own there.
#[cfg(target_family = "wasm")]
mod web;
#[cfg(target_family = "wasm")]
pub use web::{install_locale_toml, runtime_backend, when_locale_ready};

#[cfg(not(target_family = "wasm"))]
#[derive(RustEmbed)]
#[folder = "locales"]
#[include = "*.toml"]
struct LocaleAssets;

/// Per-locale lazy translation store: locale names are known up front, but
/// each locale's TOML is flattened only on the first `translate()` that asks
/// for it (desktop) or when the page installs the fetched bytes (browser).
pub struct LazyLocaleBackend {
    locales: Vec<(String, OnceLock<HashMap<String, String>>)>,
}

#[cfg(not(target_family = "wasm"))]
impl LazyLocaleBackend {
    fn translations(&self, locale: &str) -> Option<&HashMap<String, String>> {
        let (name, cell) = self.locales.iter().find(|(name, _)| name == locale)?;
        Some(cell.get_or_init(|| parse_locale(name)))
    }

    fn lookup(&self, locale: &str, key: &str) -> Option<Cow<'_, str>> {
        self.translations(locale)?
            .get(key)
            .map(|value| Cow::Borrowed(value.as_str()))
    }

    fn messages(&self, locale: &str) -> Option<Vec<(Cow<'_, str>, Cow<'_, str>)>> {
        let messages = self
            .translations(locale)?
            .iter()
            .map(|(key, value)| (Cow::Borrowed(key.as_str()), Cow::Borrowed(value.as_str())))
            .collect();
        Some(messages)
    }
}

impl Backend for LazyLocaleBackend {
    fn available_locales(&self) -> Vec<Cow<'_, str>> {
        self.locales
            .iter()
            .map(|(name, _)| Cow::Borrowed(name.as_str()))
            .collect()
    }

    fn translate(&self, locale: &str, key: &str) -> Option<Cow<'_, str>> {
        self.lookup(locale, key)
    }

    fn messages_for_locale(&self, locale: &str) -> Option<Vec<(Cow<'_, str>, Cow<'_, str>)>> {
        self.messages(locale)
    }
}

/// Build the runtime translation backend.
///
/// Each file's stem is the locale (`en.toml` -> `en`). Only the file *names*
/// are read here; the contents stay compressed until [`Backend::translate`]
/// first touches that locale.
#[cfg(not(target_family = "wasm"))]
pub fn runtime_backend() -> LazyLocaleBackend {
    let locales = LocaleAssets::iter()
        .filter_map(|path| {
            path.strip_suffix(".toml")
                .map(|locale| (locale.to_string(), OnceLock::new()))
        })
        .collect();
    LazyLocaleBackend { locales }
}

#[cfg(debug_assertions)]
const PSEUDO_LOCALE_ENV: &str = "ZEDIS_PSEUDO_LOCALE";

#[cfg(debug_assertions)]
enum PseudoSegment<'a> {
    Text(&'a str),
    Placeholder(&'a str),
}

#[cfg(debug_assertions)]
fn is_pseudo_locale_value(value: Option<&str>) -> bool {
    value.is_some_and(|raw| {
        let trimmed = raw.trim();
        trimmed == "1" || trimmed.eq_ignore_ascii_case("true")
    })
}

#[cfg(debug_assertions)]
fn pseudo_locale_enabled() -> bool {
    is_pseudo_locale_value(std::env::var(PSEUDO_LOCALE_ENV).ok().as_deref())
}

#[cfg(not(debug_assertions))]
fn pseudo_locale_enabled() -> bool {
    false
}

#[cfg(debug_assertions)]
fn apply_pseudo_locale(flat: &mut HashMap<String, String>) {
    for value in flat.values_mut() {
        *value = pseudolocalize(value);
    }
}

#[cfg(not(debug_assertions))]
fn apply_pseudo_locale(_flat: &mut HashMap<String, String>) {}

#[cfg(debug_assertions)]
fn split_pseudo_segments(input: &str) -> Vec<PseudoSegment<'_>> {
    let bytes = input.as_bytes();
    let mut segments = Vec::new();
    let mut i = 0;
    let mut text_start = 0;

    while i < bytes.len() {
        if bytes[i] == b'%' && bytes.get(i + 1) == Some(&b'{') {
            let tail = &input[i + 2..];
            if let Some(end) = tail.find('}') {
                let inner = &tail[..end];
                if !inner.contains('{') && !inner.contains('\n') {
                    if i > text_start {
                        segments.push(PseudoSegment::Text(&input[text_start..i]));
                    }
                    let next = i + 2 + end + 1;
                    segments.push(PseudoSegment::Placeholder(&input[i..next]));
                    i = next;
                    text_start = i;
                    continue;
                }
            }
        } else if bytes[i] == b'{' {
            let tail = &input[i + 1..];
            if let Some(end) = tail.find('}') {
                let inner = &tail[..end];
                if !inner.is_empty() && inner.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                    if i > text_start {
                        segments.push(PseudoSegment::Text(&input[text_start..i]));
                    }
                    let next = i + 1 + end + 1;
                    segments.push(PseudoSegment::Placeholder(&input[i..next]));
                    i = next;
                    text_start = i;
                    continue;
                }
            }
        }
        i += input[i..].chars().next().map_or(1, char::len_utf8);
    }

    if text_start < input.len() {
        segments.push(PseudoSegment::Text(&input[text_start..]));
    }
    segments
}

#[cfg(debug_assertions)]
fn pseudo_accent(c: char) -> Option<char> {
    match c {
        'a' => Some('á'),
        'e' => Some('é'),
        'i' => Some('í'),
        'o' => Some('ó'),
        'u' => Some('ú'),
        'A' => Some('Á'),
        'E' => Some('É'),
        'I' => Some('Í'),
        'O' => Some('Ó'),
        'U' => Some('Ú'),
        _ => None,
    }
}

#[cfg(debug_assertions)]
fn pseudolocalize(input: &str) -> String {
    if input.is_empty() {
        return String::new();
    }
    let segments = split_pseudo_segments(input);
    let mut prose_chars = 0usize;
    let mut vowel_count = 0usize;
    for seg in &segments {
        if let PseudoSegment::Text(text) = seg {
            for c in text.chars() {
                if !c.is_control() {
                    prose_chars += 1;
                }
                if pseudo_accent(c).is_some() {
                    vowel_count += 1;
                }
            }
        }
    }

    let target_extra = if prose_chars == 0 {
        0
    } else {
        (((prose_chars * 375) + 500) / 1000).max(1)
    };
    let vowel_budget = target_extra.min(vowel_count * 2);
    let base_extra = vowel_budget.checked_div(vowel_count).unwrap_or(0);
    let rem_extra = vowel_budget.checked_rem(vowel_count).unwrap_or(0);
    let suffix_extra = target_extra.saturating_sub(vowel_budget);

    let mut out = String::with_capacity(input.len() + target_extra * 2 + 8);
    out.push('⟦');
    let mut acc = 0usize;
    for seg in segments {
        match seg {
            PseudoSegment::Placeholder(ph) => out.push_str(ph),
            PseudoSegment::Text(text) => {
                for c in text.chars() {
                    if let Some(accented) = pseudo_accent(c) {
                        out.push(accented);
                        let mut extra = base_extra;
                        acc += rem_extra;
                        if vowel_count > 0 && acc >= vowel_count {
                            acc -= vowel_count;
                            extra += 1;
                        }
                        if extra > 0 {
                            let lower = pseudo_accent(c.to_ascii_lowercase()).unwrap_or(accented);
                            for _ in 0..extra {
                                out.push(lower);
                            }
                        }
                    } else {
                        out.push(c);
                    }
                }
            }
        }
    }

    if suffix_extra == 1 {
        out.push('~');
    } else if suffix_extra > 1 {
        out.push(' ');
        for idx in 1..suffix_extra {
            if idx % 6 == 0 && idx + 1 < suffix_extra {
                out.push(' ');
            } else {
                out.push('~');
            }
        }
    }
    out.push('⟧');
    out
}

/// Parse a v1 rust-i18n document (the whole tree belongs to that locale) and
/// flatten it to dotted keys. A malformed file yields an empty map rather
/// than panicking — every lookup then misses and falls through to `fallback`.
fn parse_toml_with_pseudo(content: &str, pseudo: bool) -> HashMap<String, String> {
    let mut flat = HashMap::new();
    let Ok(value) = toml::from_str::<Value>(content) else {
        return flat;
    };
    flatten_keys(String::new(), &value, &mut flat);
    if pseudo {
        apply_pseudo_locale(&mut flat);
    }
    flat
}

fn parse_toml(content: &str) -> HashMap<String, String> {
    parse_toml_with_pseudo(content, pseudo_locale_enabled())
}

/// Decompress and parse one embedded locale file.
#[cfg(not(target_family = "wasm"))]
fn parse_locale(locale: &str) -> HashMap<String, String> {
    let Some(file) = LocaleAssets::get(&format!("{locale}.toml")) else {
        return HashMap::new();
    };
    let Ok(content) = std::str::from_utf8(&file.data) else {
        return HashMap::new();
    };
    parse_toml(content)
}

/// Flatten a parsed locale tree into dotted keys (`section.key`), mirroring
/// rust-i18n's `flatten_keys`: objects recurse with a `prefix.key` path and
/// scalars stringify. Arrays don't occur in the locale files and are ignored.
fn flatten_keys(prefix: String, value: &Value, out: &mut HashMap<String, String>) {
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                let next = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}.{key}")
                };
                flatten_keys(next, child, out);
            }
        }
        Value::String(s) => {
            out.insert(prefix, s.clone());
        }
        Value::Bool(b) => {
            out.insert(prefix, b.to_string());
        }
        Value::Number(n) => {
            out.insert(prefix, n.to_string());
        }
        Value::Null => {
            out.insert(prefix, String::new());
        }
        Value::Array(_) => {}
    }
}

/// Run `on_ready` once `locale` can be translated.
///
/// The file is already in the binary, so this is immediate. (In the browser a
/// missing locale is fetched first.)
#[cfg(not(target_family = "wasm"))]
pub fn when_locale_ready(locale: &'static str, cx: &gpui::App, on_ready: impl FnOnce(&gpui::App) + Send + 'static) {
    let _ = locale;
    on_ready(cx);
}

#[cfg(test)]
mod tests {
    use super::{LazyLocaleBackend, parse_toml_with_pseudo, runtime_backend};
    use rust_i18n::Backend;
    use std::borrow::Cow;
    use std::sync::OnceLock;

    #[test]
    fn loads_flattens_and_resolves_locales() {
        let backend = runtime_backend();

        // All ten shipped locales are present.
        let locales = backend.available_locales();
        assert_eq!(locales.len(), 10, "expected 10 locales, got {locales:?}");
        for lang in ["en", "zh", "zh-TW", "de", "es", "fr", "ja", "ko", "pt", "ru"] {
            assert!(locales.iter().any(|l| l.as_ref() == lang), "missing locale {lang}");
        }

        // A `[section]` table flattens to the dotted `section.key` form the
        // `t!("section.key")` call sites expect.
        assert_eq!(
            backend.translate("en", "status_bar.group_admin").as_deref(),
            Some("Administration")
        );
        // Native (non-English) values resolve, not just the fallback.
        assert_eq!(
            backend.translate("zh", "status_bar.group_admin").as_deref(),
            Some("管理")
        );
        assert_eq!(backend.translate("zh-TW", "common.save").as_deref(), Some("儲存"));
        assert_eq!(backend.translate("ko", "common.save").as_deref(), Some("저장"));
        // Unknown keys return None so the `fallback = "en"` chain can engage.
        assert!(backend.translate("en", "status_bar.__does_not_exist__").is_none());
    }

    #[test]
    fn parses_only_the_touched_locale() {
        let backend = runtime_backend();

        // Construction (and listing locales) parses nothing.
        backend.available_locales();
        assert!(
            backend.locales.iter().all(|(_, cell)| cell.get().is_none()),
            "no locale should be parsed before the first translate()"
        );

        // Looking up a `zh` key inflates `zh` and nothing else.
        assert!(backend.translate("zh", "status_bar.group_admin").is_some());
        for (name, cell) in &backend.locales {
            assert_eq!(
                cell.get().is_some(),
                name == "zh",
                "unexpected parse state for locale {name}"
            );
        }
    }

    #[cfg(debug_assertions)]
    #[test]
    fn pseudo_locale_wraps_and_expands_prose_within_target_band() {
        use super::pseudolocalize;

        for source in [
            "Administration",
            "Multi-database search",
            "Click to inspect server memory, slow queries, and client connections.",
        ] {
            let out = pseudolocalize(source);
            assert!(out.starts_with('⟦'), "missing opening bracket in {out:?}");
            assert!(out.ends_with('⟧'), "missing closing bracket in {out:?}");

            let inner = &out['⟦'.len_utf8()..out.len() - '⟧'.len_utf8()];
            let orig_chars = source.chars().count();
            let expanded_chars = inner.chars().count();
            let pct = ((expanded_chars - orig_chars) as f64 / orig_chars as f64) * 100.0;
            assert!(
                (35.0..=40.0).contains(&pct),
                "expected 35-40% expansion for {source:?} -> {out:?}, got {pct:.1}%"
            );
        }

        // Short and non-vowel tokens still wrap and expand cleanly without panic.
        for short in ["Save", "TTL", "管理"] {
            let out = pseudolocalize(short);
            assert!(out.starts_with('⟦') && out.ends_with('⟧'), "{out:?}");
            let inner = &out['⟦'.len_utf8()..out.len() - '⟧'.len_utf8()];
            assert!(inner.chars().count() > short.chars().count(), "{short:?} -> {out:?}");
        }
        assert_eq!(pseudolocalize(""), "");
    }

    #[cfg(debug_assertions)]
    #[test]
    fn pseudo_locale_preserves_placeholders_verbatim() {
        use super::pseudolocalize;

        let single = pseudolocalize("Can't reach %{address}");
        assert!(single.starts_with('⟦') && single.ends_with('⟧'), "{single:?}");
        assert!(single.contains("%{address}"), "placeholder altered in {single:?}");

        let multi = pseudolocalize("%{count} items at %{address} using %{shortcut}");
        for ph in ["%{count}", "%{address}", "%{shortcut}"] {
            assert!(multi.contains(ph), "missing {ph} in {multi:?}");
        }
        let multi_prose_orig = " items at  using ".chars().count();
        let multi_inner = &multi['⟦'.len_utf8()..multi.len() - '⟧'.len_utf8()];
        let multi_prose_only = multi_inner
            .replace("%{count}", "")
            .replace("%{address}", "")
            .replace("%{shortcut}", "");
        let pct = ((multi_prose_only.chars().count() - multi_prose_orig) as f64 / multi_prose_orig as f64) * 100.0;
        assert!(
            (35.0..=40.0).contains(&pct),
            "expected 35-40% prose expansion around placeholders in {multi:?}, got {pct:.1}%"
        );

        let brace_tpl = pseudolocalize("Source: {server} / db {db} / {count} keys");
        for ph in ["{server}", "{db}", "{count}"] {
            assert!(brace_tpl.contains(ph), "missing {ph} in {brace_tpl:?}");
        }

        assert_eq!(pseudolocalize("%{a}%{b}"), "⟦%{a}%{b}⟧");
    }

    #[cfg(debug_assertions)]
    #[test]
    fn pseudo_locale_disabled_leaves_toml_untouched_and_caches_borrowed_lookups() {
        use super::is_pseudo_locale_value;

        assert!(is_pseudo_locale_value(Some("1")));
        assert!(is_pseudo_locale_value(Some("true")));
        assert!(is_pseudo_locale_value(Some(" TRUE ")));
        assert!(!is_pseudo_locale_value(None));
        assert!(!is_pseudo_locale_value(Some("")));
        assert!(!is_pseudo_locale_value(Some("0")));
        assert!(!is_pseudo_locale_value(Some("false")));

        let sample = r#"
[common]
save = "Save"
prompt = "Delete %{value} (row %{row})? This cannot be undone."
"#;
        let disabled = parse_toml_with_pseudo(sample, false);
        assert_eq!(disabled.get("common.save").map(String::as_str), Some("Save"));
        assert_eq!(
            disabled.get("common.prompt").map(String::as_str),
            Some("Delete %{value} (row %{row})? This cannot be undone.")
        );

        let enabled = parse_toml_with_pseudo(sample, true);
        let save = enabled.get("common.save").expect("common.save exists");
        let prompt = enabled.get("common.prompt").expect("common.prompt exists");
        assert!(save.starts_with('⟦') && save.ends_with('⟧'));
        assert!(prompt.contains("%{value}") && prompt.contains("%{row}"));

        // Cached in OnceLock and returned as Cow::Borrowed with zero per-call allocation.
        let cell = OnceLock::new();
        let _ = cell.set(enabled);
        let backend = LazyLocaleBackend {
            locales: vec![("en".to_string(), cell)],
        };
        let borrowed = backend.translate("en", "common.prompt").expect("cached lookup");
        assert!(matches!(borrowed, Cow::Borrowed(_)));
        assert!(borrowed.contains("%{value}") && borrowed.contains("%{row}"));
    }
}
