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

//! Update-check state and download progress tracking on [`ZedisAppState`].

use super::*;
use crate::helpers::unix_ts;

/// Minimum gap between two silent startup update checks, in seconds.
pub(super) const UPDATE_CHECK_INTERVAL: i64 = 2 * 24 * 60 * 60;

impl ZedisAppState {
    /// Whether a startup update check is due: never run, or longer than
    /// [`UPDATE_CHECK_INTERVAL`] ago.
    pub fn update_check_due(&self) -> bool {
        match self.last_update_check {
            Some(ts) => unix_ts().saturating_sub(ts) >= UPDATE_CHECK_INTERVAL,
            None => true,
        }
    }

    /// Record that an update check just ran, resetting the throttle.
    pub fn mark_update_checked(&mut self) {
        self.last_update_check = Some(unix_ts());
    }

    /// Whether the user chose to skip this exact version.
    pub fn update_skipped(&self, version: &str) -> bool {
        self.skipped_version.as_deref() == Some(version)
    }

    pub fn set_skipped_version(&mut self, version: String) {
        self.skipped_version = if version.is_empty() { None } else { Some(version) };
    }

    #[cfg(not(target_family = "wasm"))]
    pub fn last_seen_version(&self) -> Option<&str> {
        self.last_seen_version.as_deref()
    }

    #[cfg(not(target_family = "wasm"))]
    pub fn set_last_seen_version(&mut self, version: String) {
        self.last_seen_version = if version.is_empty() { None } else { Some(version) };
    }

    /// The pending update in full (version, changelog, per-arch asset).
    pub fn available_update(&self) -> Option<UpdateInfo> {
        self.available_update.clone()
    }

    /// Just the version string of the pending update — for the status-bar chip.
    pub fn available_update_version(&self) -> Option<SharedString> {
        self.available_update
            .as_ref()
            .map(|info| SharedString::from(info.version.clone()))
    }

    /// Set (or clear with `None`) the pending update and broadcast it.
    pub fn set_available_update(&mut self, info: Option<UpdateInfo>, cx: &mut Context<Self>) {
        self.available_update = info;
        cx.emit(GlobalEvent::UpdateAvailable);
    }

    /// Current installer download progress as `(downloaded, total)` bytes.
    pub fn download_progress(&self) -> Option<(u64, u64)> {
        self.download_progress
    }

    /// The same progress as a 0–100 percentage — what the title-bar chip shows.
    pub fn download_percent(&self) -> Option<u8> {
        self.download_progress
            .filter(|(_, total)| *total > 0)
            .map(|(done, total)| (done * 100 / total).min(100) as u8)
    }

    /// Set (or clear with `None`) the download progress and broadcast it.
    pub fn set_download_progress(&mut self, progress: Option<(u64, u64)>, cx: &mut Context<Self>) {
        self.download_progress = progress;
        cx.emit(GlobalEvent::UpdateDownloadProgress);
    }

    /// Whether the update chip's popover is open.
    pub fn update_prompt_open(&self) -> bool {
        self.update_prompt_open
    }

    pub fn set_update_prompt_open(&mut self, open: bool, cx: &mut Context<Self>) {
        self.update_prompt_open = open;
        cx.emit(GlobalEvent::UpdateAvailable);
    }

    /// Whether an update check (network fetch) is currently running.
    pub fn update_checking(&self) -> bool {
        self.update_checking
    }

    /// Set the "checking for updates" flag and broadcast it.
    pub fn set_update_checking(&mut self, checking: bool, cx: &mut Context<Self>) {
        self.update_checking = checking;
        cx.emit(GlobalEvent::UpdateAvailable);
    }
}
