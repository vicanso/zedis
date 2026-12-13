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

//! App-level dialogs opened from the root.
//!
//! The ones the browser also has are here; the desktop-only ones (crash
//! report, SSH host key) are one gated module away.

#[cfg(not(target_family = "wasm"))]
mod desktop;
#[cfg(all(test, not(target_family = "wasm")))]
pub(crate) use desktop::{WHATS_NEW_DIALOG_NOTES_ID, WHATS_NEW_NOTIFICATION_ACTION_ID};
#[cfg(not(target_family = "wasm"))]
pub(crate) use desktop::{
    evaluate_whats_new_on_launch, install_host_key_prompt, open_crash_dialog, whats_new_notification,
};

use crate::helpers::ConfigRecovery;
use crate::states::ZedisGlobalStore;
use gpui::{App, SharedString};
use rust_i18n::t;

/// Localized one-line account of a startup config recovery: which file, what
/// happened, and where the damaged copy was kept (the full path, so the user
/// can hand it over or inspect it).
pub(crate) fn config_recovery_message(recovery: &ConfigRecovery, cx: &App) -> SharedString {
    let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
    let file = recovery
        .path()
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let corrupt = recovery.corrupt_path().display().to_string();
    let key = match recovery {
        ConfigRecovery::RestoredFromBackup { .. } => "common.config_restored_from_backup",
        ConfigRecovery::Reset { .. } => "common.config_reset",
    };
    t!(key, file = file, corrupt = corrupt, locale = locale)
        .to_string()
        .into()
}
