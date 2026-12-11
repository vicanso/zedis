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

//! Maps technical Redis/driver errors to user-facing summaries with actionable
//! recovery steps while retaining stripped raw detail for diagnostics/copy.

use crate::error::{ConnectionErrorKind, Error};
use crate::states::{i18n_common, i18n_status_bar};
use gpui::{App, SharedString};

const DRIVER_PREFIXES: [&str; 4] = ["Redis error: ", "IO error: ", "Invalid: ", "Ssh error: "];

/// Strips internal snafu/driver error prefixes so user-facing error summaries
/// do not leak enum wrappers.
pub(super) fn strip_driver_prefix(mut raw: &str) -> &str {
    raw = raw.trim();
    loop {
        let mut stripped = false;
        for prefix in DRIVER_PREFIXES {
            if let Some(rest) = raw.strip_prefix(prefix) {
                raw = rest.trim_start();
                stripped = true;
                break;
            }
        }
        if !stripped {
            break;
        }
    }
    raw
}

/// Maps common Redis server errors and connection kinds to localized `common.*`
/// summary + next-step guidance keys.
pub(super) fn classify_error_code(raw: &str, kind: ConnectionErrorKind) -> Option<&'static str> {
    if raw.contains("WRONGTYPE") {
        Some("err_wrongtype")
    } else if raw.contains("OOM ") || raw.contains("maxmemory") {
        Some("err_oom")
    } else if raw.contains("MISCONF") {
        Some("err_misconf")
    } else if raw.contains("CROSSSLOT") {
        Some("err_crossslot")
    } else if raw.contains("NOSCRIPT") {
        Some("err_noscript")
    } else if raw.contains("max number of clients reached") || raw.contains("maxclients") {
        Some("err_maxclients")
    } else if kind == ConnectionErrorKind::ReadOnly || raw.contains("READONLY") {
        Some("err_readonly_replica")
    } else {
        None
    }
}

/// Formats an application [`Error`] into `(summary, detail)` for UI display.
///
/// When the error matches a known Redis error class or [`ConnectionErrorKind`],
/// `summary` holds plain-language guidance and `detail` holds the stripped raw
/// message. Unknown errors use the cleaned message directly with an empty
/// `detail`.
pub(super) fn format_user_error(err: &Error, cx: &App) -> (SharedString, SharedString) {
    let raw = err.to_string();
    let clean = strip_driver_prefix(&raw);
    let kind = err.connection_kind();
    if let Some(key) = classify_error_code(clean, kind) {
        (i18n_common(cx, key), SharedString::from(clean.to_string()))
    } else if kind != ConnectionErrorKind::Unknown {
        (
            i18n_status_bar(cx, kind.reason_key()),
            SharedString::from(clean.to_string()),
        )
    } else {
        (SharedString::from(clean.to_string()), SharedString::default())
    }
}

#[cfg(test)]
mod tests {
    use super::{ConnectionErrorKind, classify_error_code, strip_driver_prefix};

    #[test]
    fn strip_driver_prefix_removes_internal_wrappers() {
        assert_eq!(
            strip_driver_prefix("Redis error: WRONGTYPE Operation against a key"),
            "WRONGTYPE Operation against a key"
        );
        assert_eq!(strip_driver_prefix("IO error: Connection reset"), "Connection reset");
        assert_eq!(strip_driver_prefix("Invalid: bad argument"), "bad argument");
        assert_eq!(
            strip_driver_prefix("Ssh error: Redis error: handshake failed"),
            "handshake failed"
        );
    }

    #[test]
    fn classify_error_code_maps_common_redis_errors() {
        assert_eq!(
            classify_error_code(
                "WRONGTYPE Operation against a key holding the wrong kind of value",
                ConnectionErrorKind::Unknown
            ),
            Some("err_wrongtype")
        );
        assert_eq!(
            classify_error_code(
                "OOM command not allowed when used memory > 'maxmemory'.",
                ConnectionErrorKind::Unknown
            ),
            Some("err_oom")
        );
        assert_eq!(
            classify_error_code(
                "MISCONF Redis is configured to save RDB snapshots",
                ConnectionErrorKind::Unknown
            ),
            Some("err_misconf")
        );
        assert_eq!(
            classify_error_code(
                "CROSSSLOT Keys in request don't hash to the same slot",
                ConnectionErrorKind::Unknown
            ),
            Some("err_crossslot")
        );
        assert_eq!(
            classify_error_code("NOSCRIPT No matching script", ConnectionErrorKind::Unknown),
            Some("err_noscript")
        );
        assert_eq!(
            classify_error_code("ERR max number of clients reached", ConnectionErrorKind::Unknown),
            Some("err_maxclients")
        );
        assert_eq!(
            classify_error_code(
                "READONLY You can't write against a read only replica.",
                ConnectionErrorKind::ReadOnly
            ),
            Some("err_readonly_replica")
        );
        assert_eq!(
            classify_error_code("ERR syntax error", ConnectionErrorKind::Unknown),
            None
        );
    }
}
