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
//! recovery steps while retaining cleaned detail for diagnostics/copy.

use crate::error::{ConnectionErrorKind, Error};
use crate::states::{i18n_common, i18n_status_bar};
use gpui::{App, SharedString};

/// Formats an application [`Error`] into `(summary, detail)` for UI display.
///
/// When the error matches a known Redis reply class or [`ConnectionErrorKind`],
/// `summary` holds plain-language guidance and `detail` holds the cleaned raw
/// message. Unknown errors use the cleaned message directly with an empty
/// `detail`.
pub(super) fn format_user_error(err: &Error, cx: &App) -> (SharedString, SharedString) {
    let clean = err.clean_detail();
    let kind = err.connection_kind();
    if let Some(reply_kind) = err.server_reply_kind() {
        (i18n_common(cx, reply_kind.i18n_key()), SharedString::from(clean))
    } else if kind != ConnectionErrorKind::Unknown {
        (i18n_status_bar(cx, kind.reason_key()), SharedString::from(clean))
    } else {
        (SharedString::from(clean), SharedString::default())
    }
}

#[cfg(test)]
mod tests {
    use super::{format_user_error, i18n_common, i18n_status_bar};
    use crate::error::{ConnectionErrorKind, Error, ServerReplyErrorKind};
    use crate::test_support::init_ui;
    use gpui::TestAppContext;
    use zedis_connection::error::Error as ConnectionError;

    #[test]
    fn cleans_nested_driver_prefixes_and_classifies_server_replies() {
        let nested = Error::Invalid {
            message: "Ssh error: Redis error: handshake failed".to_string(),
        };
        assert_eq!(nested.clean_detail(), "handshake failed");

        for (code, detail, expected) in [
            (
                "WRONGTYPE",
                "Operation against a key holding the wrong kind of value",
                ServerReplyErrorKind::WrongType,
            ),
            (
                "OOM",
                "command not allowed when used memory > 'maxmemory'.",
                ServerReplyErrorKind::Oom,
            ),
            (
                "MISCONF",
                "Redis is configured to save RDB snapshots",
                ServerReplyErrorKind::Misconf,
            ),
            (
                "CROSSSLOT",
                "Keys in request don't hash to the same slot",
                ServerReplyErrorKind::CrossSlot,
            ),
            ("NOSCRIPT", "No matching script", ServerReplyErrorKind::NoScript),
            ("ERR", "max number of clients reached", ServerReplyErrorKind::MaxClients),
            (
                "READONLY",
                "You can't write against a read only replica.",
                ServerReplyErrorKind::ReadOnlyReplica,
            ),
        ] {
            let err = Error::Connection {
                source: ConnectionError::server_reply(code, detail),
            };
            assert_eq!(err.server_reply_kind(), Some(expected), "{code}");
            assert!(!err.clean_detail().starts_with("Redis error:"));
        }

        let syntax = Error::Connection {
            source: ConnectionError::server_reply("ERR", "syntax error"),
        };
        assert_eq!(syntax.server_reply_kind(), None);
        assert_eq!(syntax.connection_kind(), ConnectionErrorKind::Unknown);
    }

    #[gpui::test]
    fn formats_user_error_from_structured_server_replies(cx: &mut TestAppContext) {
        init_ui(cx);
        cx.update(|cx| {
            let noperm = Error::Connection {
                source: ConnectionError::server_reply("NOPERM", "no permissions to run 'get'"),
            };
            let (summary, detail) = format_user_error(&noperm, cx);
            assert_eq!(
                summary,
                i18n_status_bar(cx, ConnectionErrorKind::Permission.reason_key())
            );
            assert!(detail.contains("no permissions to run 'get'"), "{detail}");
            assert!(!detail.starts_with("Redis error:"), "{detail}");

            let wrongtype = Error::Connection {
                source: ConnectionError::server_reply("WRONGTYPE", "Operation against a key"),
            };
            let (summary, detail) = format_user_error(&wrongtype, cx);
            assert_eq!(summary, i18n_common(cx, ServerReplyErrorKind::WrongType.i18n_key()));
            assert!(detail.contains("Operation against a key"), "{detail}");
            assert!(!detail.starts_with("Redis error:"), "{detail}");
        });
    }
}
