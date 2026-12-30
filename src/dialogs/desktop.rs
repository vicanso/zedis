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

//! The app-level dialogs the browser has no use for: the crash report, the
//! SSH host-key confirmation.
//!
//! One gated `mod` in `dialogs.rs` instead of a `#[cfg]` on each function and
//! on each import only some of them need — the shape `root/desktop.rs` and
//! `dump_restore/file.rs` already use. Every import below is desktop-only by
//! construction, so none of them needs a gate of its own.

use crate::connection::{HostKeyPrompt, set_host_key_approver};
use crate::helpers::channel;
use crate::helpers::{CrashReport, card_background, get_mono_font_family, logs_dir, pacing};
use crate::states::{ZedisGlobalStore, i18n_common, i18n_crash, i18n_servers, i18n_update};
use gpui::{App, Pixels, SharedString, Window, div, prelude::*, px, rems};
use gpui_kit::TestSupportExt;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Sizable,
    button::Button,
    notification::Notification,
    scroll::ScrollableElement,
    text::{TextView, TextViewStyle},
    v_flex,
};
use rust_i18n::t;
use std::sync::Arc;
use tracing::error;
use zedis_ui::ZedisDialog;

const CHANGELOG_MD: &str = include_str!("../../CHANGELOG.md");

#[cfg(test)]
pub(crate) const WHATS_NEW_NOTIFICATION_ACTION_ID: &str = "whats-new-notification-action";
#[cfg(not(test))]
const WHATS_NEW_NOTIFICATION_ACTION_ID: &str = "whats-new-notification-action";

#[cfg(test)]
pub(crate) const WHATS_NEW_DIALOG_NOTES_ID: &str = "whats-new-dialog-notes";
#[cfg(not(test))]
const WHATS_NEW_DIALOG_NOTES_ID: &str = "whats-new-dialog-notes";

/// "Zedis closed unexpectedly last time": the panic message and where the full
/// report (with backtrace) was written, plus a one-click way to the folder so it
/// can be attached to an issue.
pub(crate) fn open_crash_dialog(report: &CrashReport, window: &mut Window, cx: &mut App) {
    let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
    let body = i18n_crash(cx, "body");
    let summary: SharedString = report.summary.clone().into();
    let saved: SharedString = t!(
        "crash.report_saved",
        path = report.path.display().to_string(),
        locale = &locale
    )
    .to_string()
    .into();
    let muted = cx.theme().muted_foreground;
    let mono = get_mono_font_family();
    ZedisDialog::new(i18n_crash(cx, "title"))
        .icon(IconName::TriangleAlert)
        .child(move || {
            v_flex()
                .gap_2()
                .child(body.clone())
                .when(!summary.is_empty(), |this| {
                    this.child(div().font_family(mono.clone()).text_sm().child(summary.clone()))
                })
                .child(div().text_xs().text_color(muted).child(saved.clone()))
        })
        .ok_text(i18n_crash(cx, "open_logs"))
        .cancel_text(i18n_crash(cx, "dismiss"))
        .on_ok(|_, _window, cx| {
            match logs_dir() {
                Some(logs) => cx.open_with_system(&logs),
                None => error!("failed to resolve logs directory"),
            }
            true
        })
        .open(window, cx);
}

/// SSH host keys seen for the first time are confirmed here rather than
/// trusted silently: the connection layer hands the fingerprint over a
/// channel, this foreground drainer opens a dialog on the active window,
/// and the answer travels back. No window to ask in, or no answer within
/// two minutes, declines — the connect fails with a message that says so
/// and can simply be retried.
pub(crate) fn install_host_key_prompt(cx: &mut App) {
    let (tx, rx) = channel::unbounded::<(HostKeyPrompt, channel::Sender<bool>)>();
    set_host_key_approver(Arc::new(move |prompt| {
        let tx = tx.clone();
        Box::pin(async move {
            let (answer_tx, answer_rx) = channel::bounded::<bool>(1);
            if tx.send((prompt, answer_tx)).await.is_err() {
                return false;
            }
            let wait = async { answer_rx.recv().await.unwrap_or(false) };
            let give_up = async {
                smol::Timer::after(pacing::HOST_KEY_PROMPT_TIMEOUT).await;
                false
            };
            smol::future::or(wait, give_up).await
        })
    }));
    cx.spawn(async move |cx| {
        while let Ok((prompt, answer)) = rx.recv().await {
            let (done_tx, done_rx) = channel::bounded::<()>(1);
            let opened = cx.update(|cx| {
                let Some(window) = cx.active_window() else {
                    return false;
                };
                window
                    .update(cx, |_, window, cx| {
                        open_host_key_dialog(prompt, answer.clone(), done_tx.clone(), window, cx)
                    })
                    .is_ok()
            });
            if !opened {
                // Nothing to ask in: decline rather than leave the connect
                // hanging until the timeout.
                let _ = answer.try_send(false);
            } else {
                // Wait for the current host-key modal to resolve before opening
                // the next one so two confirmations never stack over each other.
                let wait = async {
                    let _ = done_rx.recv().await;
                };
                let timeout = async {
                    smol::Timer::after(pacing::HOST_KEY_PROMPT_TIMEOUT).await;
                };
                smol::future::or(wait, timeout).await;
            }
        }
    })
    .detach();
}

pub(crate) fn open_host_key_dialog(
    prompt: HostKeyPrompt,
    answer: channel::Sender<bool>,
    done: channel::Sender<()>,
    window: &mut Window,
    cx: &mut App,
) {
    let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
    let body = t!(
        "servers.ssh_hostkey_body",
        host = &prompt.host,
        port = prompt.port,
        algorithm = &prompt.algorithm,
        fingerprint = &prompt.fingerprint,
        locale = &locale
    )
    .to_string();
    let accept = answer.clone();
    let done_ok = done.clone();
    ZedisDialog::new(i18n_servers(cx, "ssh_hostkey_title"))
        .icon(IconName::Info)
        .message(body)
        .ok_text(i18n_servers(cx, "ssh_hostkey_accept"))
        .cancel_text(i18n_servers(cx, "ssh_hostkey_reject"))
        .overlay_closable(false)
        .on_ok(move |_, _window, _cx| {
            let _ = accept.try_send(true);
            let _ = done_ok.try_send(());
            true
        })
        // Fires after OK too; the bounded(1) channel then already holds
        // `true`, so this `false` is dropped.
        .on_close(move |_, _window, _cx| {
            let _ = answer.try_send(false);
            let _ = done.try_send(());
        })
        .open(window, cx);
}

/// Decides whether startup should show the post-update "What's new" toast:
/// only when a previous launch already recorded a different version AND the
/// user has servers configured (never on a fresh install or empty config).
pub(crate) fn evaluate_whats_new_on_launch(
    last_seen: Option<&str>,
    current: &str,
    has_servers: bool,
) -> Option<String> {
    let prev = last_seen.map(str::trim).filter(|s| !s.is_empty())?;
    let cur = current.trim();
    if cur.is_empty() || prev == cur || !has_servers {
        return None;
    }
    Some(cur.to_string())
}

/// Extracts the release-notes body for `version` (e.g. `"0.19.0"`) from
/// `CHANGELOG.md`, stopping at the next `## ` section heading.
pub(crate) fn changelog_section(changelog: &str, version: &str) -> Option<String> {
    let target = version.trim().trim_start_matches('v');
    if target.is_empty() {
        return None;
    }
    let mut collecting = false;
    let mut lines = Vec::new();
    for line in changelog.lines() {
        if let Some(rest) = line.strip_prefix("## ") {
            if collecting {
                break;
            }
            let token = rest.trim_start();
            let heading_ver = if let Some(inner) = token.strip_prefix('[') {
                inner.split(']').next().unwrap_or("")
            } else {
                token
                    .split(|c: char| c.is_whitespace() || c == '(')
                    .next()
                    .unwrap_or("")
            };
            if heading_ver.trim().trim_start_matches('v') == target {
                collecting = true;
            }
            continue;
        }
        if collecting {
            lines.push(line);
        }
    }
    let body = lines.join("\n");
    let trimmed = body.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn whats_new_notes_style() -> TextViewStyle {
    TextViewStyle::default()
        .paragraph_gap(rems(0.45))
        .heading_font_size(|level, base: Pixels| match level {
            1 => base * 1.2,
            2 => base * 1.12,
            3 => base * 1.04,
            _ => base,
        })
}

pub(crate) fn open_whats_new_dialog(version: &str, window: &mut Window, cx: &mut App) {
    let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
    let title: SharedString = t!("update.whats_new_title", version = version, locale = &locale)
        .to_string()
        .into();
    let body = changelog_section(CHANGELOG_MD, version)
        .unwrap_or_else(|| t!("update.whats_new_empty", version = version, locale = &locale).to_string());
    let border = cx.theme().border;
    let radius = cx.theme().radius;
    let bg = card_background(cx);
    let long = body.lines().count() > 16 || body.chars().count() > 900;
    ZedisDialog::new(title)
        .icon(IconName::Info)
        .w(px(580.))
        .child(move || {
            let markdown = TextView::markdown("whats-new-markdown", body.clone()).style(whats_new_notes_style());
            let card = div()
                .id(WHATS_NEW_DIALOG_NOTES_ID)
                .test_support()
                .w_full()
                .rounded(radius)
                .bg(bg)
                .border_1()
                .border_color(border)
                .overflow_hidden();
            if long {
                card.child(div().w_full().h(rems(22.)).p_3().child(markdown).overflow_y_scrollbar())
                    .into_any_element()
            } else {
                card.p_3().child(markdown).into_any_element()
            }
        })
        .ok_text(i18n_common(cx, "close"))
        .open(window, cx);
}

/// Non-modal post-update toast offering a one-click jump to this version's
/// changelog notes.
pub(crate) fn whats_new_notification(version: &str, cx: &App) -> Notification {
    let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
    let notice = t!("update.whats_new_notice", version = version, locale = &locale).to_string();
    let action_label = i18n_update(cx, "whats_new_action");
    let version = version.to_string();
    struct WhatsNewNotification;
    Notification::info(notice)
        .id::<WhatsNewNotification>()
        .action(move |_notification, _window, cx| {
            let version = version.clone();
            Button::new(WHATS_NEW_NOTIFICATION_ACTION_ID)
                .outline()
                .xsmall()
                .label(action_label.clone())
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.dismiss(window, cx);
                    let version = version.clone();
                    window.defer(cx, move |window, cx| open_whats_new_dialog(&version, window, cx));
                }))
        })
}

#[cfg(test)]
mod tests {
    use super::{CHANGELOG_MD, changelog_section, evaluate_whats_new_on_launch};

    #[test]
    fn changelog_section_extracts_matching_release_and_stops_at_next() {
        let sample = "\
# Changelog

## [0.20.0](https://example.com) - 2026-12-20

### Features
- New thing

## [0.19.0](https://example.com) - 2026-12-12

### Bug Fixes
- Fixed thing
";
        assert_eq!(
            changelog_section(sample, "0.20.0").as_deref(),
            Some("### Features\n- New thing")
        );
        assert_eq!(
            changelog_section(sample, "v0.19.0").as_deref(),
            Some("### Bug Fixes\n- Fixed thing")
        );
        assert_eq!(changelog_section(sample, "0.18.0"), None);
        assert!(changelog_section(CHANGELOG_MD, "0.19.0").is_some());
    }

    #[test]
    fn whats_new_only_fires_after_prior_version_with_configured_servers() {
        assert_eq!(evaluate_whats_new_on_launch(None, "0.19.0", false), None);
        assert_eq!(evaluate_whats_new_on_launch(None, "0.19.0", true), None);
        assert_eq!(evaluate_whats_new_on_launch(Some("0.19.0"), "0.19.0", true), None);
        assert_eq!(evaluate_whats_new_on_launch(Some("0.18.0"), "0.19.0", false), None);
        assert_eq!(
            evaluate_whats_new_on_launch(Some("0.18.0"), "0.19.0", true).as_deref(),
            Some("0.19.0")
        );
    }
}
