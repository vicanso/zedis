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

//! Session lifecycle, scan resets, feature probing, link/command error
//! classification, client-pause bookkeeping, and write-lock window management
//! on [`ZedisServerState`].

use super::ZedisServerState;
use super::alerts;
use super::event::{ServerEvent, ServerTask};
use super::stat::{ClientPause, get_metrics_cache};
use super::types::ConnectionHealth;
use crate::connection::{
    Capability, CommandErrorVerdict, PauseMode, WRITE_UNLOCK_SECS, classify_server_command_error, client_unpause,
    forget_client, get_server, get_servers, invalidate_server_features, lock_writes, probe_server_features,
    unlock_writes,
};
use crate::error::{ConnectionErrorKind, Error};
use crate::states::{command_unavailable_message, i18n_clients_manager, i18n_common, i18n_status_bar};
use gpui::SharedString;
use gpui::prelude::*;
use std::sync::Arc;
use std::time::Duration;
use web_time::Instant;

impl ZedisServerState {
    /// Mark this state as belonging to an inactive (background) workspace tab
    /// — see the `background` field. Clearing the flag also resets the
    /// throttle window so a re-activated tab refreshes on its next heartbeat
    /// tick instead of waiting out the relaxed interval.
    pub fn set_background(&mut self, background: bool) {
        self.link.set_background(background);
    }

    /// Whether this state belongs to an inactive (background) workspace tab.
    /// View-owned poll loops (e.g. the command-stats sampler) read this to
    /// pause their own traffic while the tab is hidden.
    ///
    /// Also true while nobody is looking at the app at all
    /// (`pacing::unattended`): a hidden browser page, or a desktop window that
    /// has been inactive for a while.
    pub fn is_background(&self) -> bool {
        self.link.is_background()
    }

    /// Reset all scan-related state (clears keys, cursors, etc.)
    ///
    /// Called when switching servers or starting a new scan.
    pub fn reset_scan(&mut self, cx: &mut Context<Self>) {
        self.reset_scan_inner(SharedString::default(), false, cx);
    }

    pub fn begin_refresh_scan(&mut self, cx: &mut Context<Self>) {
        let keyword = self.scan.query().keyword();
        self.reset_scan_inner(keyword, true, cx);
    }

    pub(super) fn reset_scan_inner(&mut self, keyword: SharedString, keep_rows: bool, cx: &mut Context<Self>) {
        self.scan.reset_for_query(keyword, keep_rows);
        if !keep_rows {
            // Both events describe rows that just went away: the tree
            // collapses and scrolls back to the top, then rebuilds empty. A
            // refresh has neither to report — the rows on screen are still
            // the ones it was built from — and announcing it anyway would
            // cost a full rebuild of the tree it already has.
            cx.emit(ServerEvent::KeyScanReset);
            cx.emit(ServerEvent::KeyTreeUpdated);
        }
    }

    /// If the currently-tracked server has been removed from the
    /// configured server list, drop our reference to it and clean up
    /// the cached client / metrics. Without this the heartbeat keeps
    /// firing against a phantom id and logs `Redis config not found`
    /// once per tick.
    pub fn clear_if_removed(&mut self, cx: &mut Context<Self>) {
        if self.server_id.is_empty() {
            return;
        }
        let still_exists = get_servers()
            .map(|servers| servers.iter().any(|s| s.id == self.server_id.as_ref()))
            .unwrap_or(true);
        if still_exists {
            return;
        }
        forget_client(&self.at());
        get_metrics_cache().remove_server(self.server_id.as_str());
        self.reset(cx);
    }

    /// Reset all state when switching to a different server
    pub(super) fn reset(&mut self, cx: &mut Context<Self>) {
        let prev_server_id = self.server_id.clone();
        // A window belongs to the server it was opened on.
        self.lock.forget_window();
        self.server_id = SharedString::default();
        self.facts.reset();
        self.scan.forget_server();
        self.open.forget_server();
        self.link.reset();
        self.reset_scan(cx);
        self.terminal = false;
        self.report_findings.clear();
        self.readings.reset();
        // A reshard task from the previous server can no longer report back
        // (its completion callback is stale-guarded) — drop its progress.
        self.reshard_progress = None;
        // An INFO snapshot from the previous connection would only produce
        // a meaningless all-changed diff on the next server.
        self.info_snapshot = None;
        self.pending_keyspace_prefix = None;
        #[cfg(not(target_family = "wasm"))]
        self.stop_sentinel_watch();
        if !prev_server_id.is_empty() && alerts::get_active_alerts_snapshot().remove_server(prev_server_id.as_ref()) {
            Self::emit_alerts_updated(cx);
        }
    }

    /// Add new keys with their types to the loaded ones ([`KeyScan::extend`]).
    pub(super) fn extend_keys(&mut self, keys: Vec<(SharedString, SharedString, i64)>) {
        self.scan.extend(keys);
    }

    /// Runs the command probe in the background. Skipped when a probed
    /// matrix is already cached for this server (a db switch, a reconnect);
    /// `force` discards the cache and probes again.
    pub fn probe_features(&mut self, force: bool, cx: &mut Context<Self>) {
        let server_id = self.server_id.clone();
        if server_id.is_empty() {
            return;
        }
        if force {
            invalidate_server_features(server_id.as_str());
            self.facts.set_features(Arc::default());
            cx.emit(ServerEvent::FeaturesProbed);
        } else if self.facts.feature_matrix().probed {
            return;
        }
        let db = self.db;
        let id = server_id.clone();
        self.spawn(
            ServerTask::ProbeFeatures,
            move || async move { Ok(probe_server_features(id.as_str(), db).await?) },
            move |this, result, cx| {
                if let Ok(features) = result {
                    this.facts.set_features(features);
                    cx.emit(ServerEvent::FeaturesProbed);
                    cx.notify();
                }
            },
            cx,
        );
    }

    /// Discards the cached matrix and probes again — the "Re-probe" button.
    pub fn reprobe_features(&mut self, cx: &mut Context<Self>) {
        self.probe_features(true, cx);
    }

    /// Handles the errors that mean "the link, not the command": a dropped
    /// connection (laptop woke up, VPN flipped, server restarted), a server
    /// that is loading / busy / cluster-down, or a topology change (`READONLY`
    /// / `MASTERDOWN` after a Sentinel or Cluster failover, where the cached
    /// client still points at the demoted master). Drops the stale client so
    /// the next call — or the 2s heartbeat — rebuilds it, and replaces the
    /// raw error with one throttled, localized notice. Returns `true` when
    /// the error was taken care of here.
    pub fn note_link_error(&mut self, error: &Error, cx: &mut Context<Self>) -> bool {
        use ConnectionErrorKind as K;
        let kind = error.connection_kind();
        let message = match kind {
            K::ReadOnly | K::MasterDown => {
                // A standalone replica really is read-only — that's not a
                // failover, let the raw error through.
                let server_type = self.nodes_description().server_type.clone();
                if server_type != "Sentinel" && server_type != "Cluster" {
                    return false;
                }
                forget_client(&self.at());
                i18n_status_bar(cx, "conn_master_changed")
            }
            K::Network => {
                forget_client(&self.at());
                match self.link.connection_health {
                    // The status bar already shows "reconnecting" — no toast
                    // per failed click on top of it.
                    ConnectionHealth::Reconnecting | ConnectionHealth::Offline => return true,
                    ConnectionHealth::Connected => i18n_status_bar(cx, "conn_lost"),
                    // The empty editor already draws `link_problem()` with
                    // host and error. A toast is window-global, so it would
                    // follow the user onto every other tab.
                    ConnectionHealth::Unknown => return true,
                }
            }
            K::Timeout | K::Loading | K::Busy | K::ClusterDown => i18n_status_bar(cx, kind.reason_key()),
            _ => return false,
        };
        if self.link.link_notice_due() {
            self.emit_warning_notification(message, cx);
        }
        true
    }

    /// Feeds a failed command's error into the feature matrix. Returns
    /// `true` when it was an unsupported/denied reply the matrix now accounts
    /// for — newly learned (a localized notice is shown and `FeaturesProbed`
    /// fires so panels degrade) or already known (silent) — so the caller can
    /// skip its own raw-error toast. Views that run their own tasks (monitor,
    /// pub/sub) call this too.
    pub fn note_command_error(&mut self, error: &Error, cx: &mut Context<Self>) -> bool {
        let Error::Connection { source } = error else {
            return false;
        };
        match classify_server_command_error(self.server_id.as_str(), self.facts.feature_matrix(), source) {
            CommandErrorVerdict::Updated { changed, features } => {
                self.facts.set_features(features);
                for (command, status) in changed {
                    let message = command_unavailable_message(cx, command, status);
                    self.emit_warning_notification(message, cx);
                }
                cx.emit(ServerEvent::FeaturesProbed);
                cx.notify();
                true
            }
            CommandErrorVerdict::AlreadyExplained => true,
            CommandErrorVerdict::Unrelated => false,
        }
    }

    /// Remember what the link failed with, for [`Self::link_problem`].
    /// TLS-aware, like the status bar's reason: a link dropped on a
    /// plaintext connection points at the TLS toggle.
    pub(crate) fn note_link_failure(&mut self, error: &Error) {
        let tls_enabled = get_server(&self.server_id)
            .map(|server| server.tls.unwrap_or(false))
            .unwrap_or(false);
        let kind = error.connection_kind_tls_aware(tls_enabled);
        self.link.note_failure(kind, error.to_string().into());
    }

    /// Whether this entry's writes are locked by default (ADR 14): its own
    /// setting, else its tag — production is.
    pub fn write_locked(&self) -> bool {
        get_server(&self.server_id).is_ok_and(|server| server.write_locked())
    }

    /// Remember the `CLIENT PAUSE` the clients panel just sent, so the
    /// status bar can show it on a server that will not say (Redis).
    pub fn note_client_pause(&mut self, mode: PauseMode, timeout_ms: u64, cx: &mut Context<Self>) {
        self.readings.note_client_pause(mode, timeout_ms);
        cx.notify();
    }

    /// The clients panel lifted the pause.
    pub fn note_client_unpause(&mut self, cx: &mut Context<Self>) {
        self.readings.clear_client_pause();
        cx.notify();
    }

    /// Whether clients are paused right now, for how long and by whose
    /// word — the server's (Valkey 8.1+), else this app's own record.
    pub fn client_pause(&self) -> Option<ClientPause> {
        self.readings.client_pause()
    }

    /// `CLIENT UNPAUSE` on every master — the status bar chip's click.
    /// Idempotent and harmless where nothing is paused, so no question.
    pub fn unpause_clients(&mut self, cx: &mut Context<Self>) {
        if !self.can(Capability::KillClient) {
            self.emit_warning_notification(i18n_clients_manager(cx, "readonly_blocked"), cx);
            return;
        }
        self.readings.clear_client_pause();
        let at = self.at();
        self.spawn(
            ServerTask::ClientUnpause,
            move || async move { Ok(client_unpause(&at).await?) },
            |this, result, cx| {
                if result.is_ok() {
                    this.emit_success_notification(
                        i18n_clients_manager(cx, "unpause_success"),
                        "CLIENT UNPAUSE".into(),
                        cx,
                    );
                    this.refresh_redis_info(cx);
                }
            },
            cx,
        );
    }

    /// How much of the open write window is left, if one is open.
    pub fn unlock_remaining(&self) -> Option<Duration> {
        self.lock.remaining()
    }

    /// Open the write window: leave `SafeMode` for `WRITE_UNLOCK_SECS`, then
    /// go back by a timer. The caller has had the lock's question answered
    /// (`DangerKind::WriteLocked`, by name on production). In the browser
    /// the bridge is told too, and a bridge that refuses closes the window
    /// again here: a page that believes itself unlocked while the bridge
    /// refuses every write would be the worse state.
    pub fn unlock_writes(&mut self, cx: &mut Context<Self>) {
        if self.lock.strict_readonly() {
            return;
        }
        let window = Duration::from_secs(WRITE_UNLOCK_SECS);
        let until = Instant::now() + window;
        let timer = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(window).await;
            let _ = this.update(cx, |this, cx| this.expire_unlock(cx));
        });
        self.lock.open(until, timer);
        let at = self.at();
        self.spawn(
            ServerTask::UnlockWrites,
            move || async move { Ok(unlock_writes(&at).await?) },
            move |this, result, cx| {
                if let Err(e) = result {
                    this.lock.refuse();
                    let message = i18n_status_bar(cx, "unlock_failed").replace("%{error}", &e.to_string());
                    this.emit_warning_notification(message.into(), cx);
                    cx.emit(ServerEvent::ServerInfoUpdated);
                }
            },
            cx,
        );
        cx.emit(ServerEvent::ServerInfoUpdated);
        cx.notify();
    }

    /// Close the window early. The bridge is told the same, so a script
    /// cannot keep using a window the page has closed.
    pub fn lock_writes(&mut self, cx: &mut Context<Self>) {
        if !self.lock.is_open() {
            return;
        }
        self.relock(cx);
        let at = self.at();
        self.spawn(
            ServerTask::LockWrites,
            move || async move { Ok(lock_writes(&at).await?) },
            |_this, _result, _cx| {},
            cx,
        );
    }

    /// The timer's end: locked again, and said so — the person who unlocked
    /// may be mid-thought, and the next write refusing without a word would
    /// read as a bug.
    fn expire_unlock(&mut self, cx: &mut Context<Self>) {
        if !self.lock.is_open() {
            return;
        }
        self.relock(cx);
        let server_name = get_server(&self.server_id).map(|s| s.name).unwrap_or_default();
        let message = i18n_status_bar(cx, "relocked_message").replace("%{server}", &server_name);
        self.emit_info_notification(message.into(), cx);
    }

    fn relock(&mut self, cx: &mut Context<Self>) {
        self.lock.close();
        cx.emit(ServerEvent::ServerInfoUpdated);
        cx.notify();
    }

    pub fn toggle_readonly(&mut self, cx: &mut Context<Self>) {
        if !self.lock.toggle() {
            self.add_error_message(
                "toggle_readonly".to_string(),
                i18n_common(cx, "strict_readonly_locked").to_string(),
                String::new(),
                cx,
            );
            return;
        }
        cx.emit(ServerEvent::ServerInfoUpdated);
    }
}
