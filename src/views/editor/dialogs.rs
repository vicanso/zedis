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

//! Key-level dialogs of the editor toolbar: rename (with overwrite
//! confirm), copy-to-server, and the cross-server value diff.
//! Split out of `editor.rs`.

use super::*;
use gpui::App;

/// The rename dialog's field, by which a UI test finds it.
const RENAME_INPUT_ID: &str = "rename-key-input";
/// Notification action button offering plain `DEL` confirmation after a
/// guarded `DELEX … IFDEQ` delete detects concurrent modification.
#[cfg(test)]
pub(super) const DELETE_CONFLICT_ANYWAY_BUTTON_ID: &str = "editor-delete-conflict-anyway";
#[cfg(not(test))]
const DELETE_CONFLICT_ANYWAY_BUTTON_ID: &str = "editor-delete-conflict-anyway";

struct DeleteConflictNotification;

struct RenameKeyForm {
    input: Entity<InputState>,
}

impl Render for RenameKeyForm {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        Input::new(&self.input).id(RENAME_INPUT_ID)
    }
}

impl ZedisEditor {
    /// Open the rename dialog, prefilled with the current key name. OK
    /// fires a `RENAMENX`; a destination collision comes back via
    /// `ServerEvent::RenameTargetExists` and routes to the overwrite confirm.
    pub(super) fn open_rename_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.readonly {
            return;
        }
        let Some(key) = self.server_state.read(cx).key() else {
            return;
        };
        self.rename_input_state.update(cx, |state, cx| {
            state.set_value(key.clone(), window, cx);
        });
        let input_child = self.rename_input_state.clone();
        let body_view = cx.new(|_| RenameKeyForm { input: input_child });
        let input_ok = self.rename_input_state.clone();
        let input_focus = self.rename_input_state.clone();
        let server_state = self.server_state.clone();
        let old = key.clone();
        ZedisDialog::new(i18n_editor(cx, "rename_title"))
            .w(px(420.))
            .ok_text(i18n_common(cx, "confirm"))
            .cancel_text(i18n_common(cx, "cancel"))
            .button_props(
                dialog_button_props(cx)
                    .ok_text(i18n_common(cx, "confirm"))
                    .cancel_text(i18n_common(cx, "cancel")),
            )
            .child(move || body_view.clone())
            .on_ok(move |_, _window, cx| {
                let typed = input_ok.read(cx).value();
                // Unchanged is decided before trimming: a key whose name
                // ends in a space would otherwise be renamed to its trimmed
                // self by a plain OK.
                if typed.as_ref() == old.as_ref() {
                    return true;
                }
                let new = typed.trim().to_string();
                if new.is_empty() || new.as_str() == old.as_ref() {
                    return true;
                }
                let old = old.clone();
                let new: SharedString = new.into();
                server_state.update(cx, move |state, cx| {
                    state.rename_key(old, new, false, cx);
                });
                true
            })
            .open(window, cx);
        // After the dialog is open, not before: opening one takes the focus
        // for itself, so a field focused first was left without it — the
        // name could not be typed over until it was clicked — and was what
        // the dialog gave the focus back to when it closed.
        input_focus.update(cx, |state, cx| state.focus(window, cx));
    }

    /// Confirm dialog shown when a rename would overwrite an existing key;
    /// proceeding issues a clobbering `RENAME`.
    pub(super) fn open_overwrite_confirm(
        &mut self,
        old: SharedString,
        new: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_state = self.server_state.clone();
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
        let message = t!("editor.rename_overwrite_prompt", key = new.as_ref(), locale = locale).to_string();
        // The key under the new name is gone once this goes ahead, so it is
        // a danger confirm — Return answers Cancel — and the button says
        // "Overwrite", where the shared default said "Delete" (#186).
        ZedisDialog::new_alert(i18n_editor(cx, "rename_overwrite_title"), message)
            .danger()
            .ok_text(i18n_editor(cx, "save_conflict_overwrite"))
            .cancel_text(i18n_common(cx, "cancel"))
            .ok_shortcut(humanize_keystroke("secondary-enter"))
            .on_ok(move |_, window, cx| {
                let (old, new) = (old.clone(), new.clone());
                server_state.update(cx, move |state, cx| {
                    state.rename_key(old, new, true, cx);
                });
                window.close_dialog(cx);
                true
            })
            .open(window, cx);
    }

    /// Confirm dialog for a refused compare-and-set save (`SET … IFEQ`
    /// answered nil): another writer changed the value after it was loaded,
    /// and the reload has already put the winner's value on screen.
    /// Proceeding force-writes the carried draft — the exact bytes the
    /// refused save tried — via the non-CAS path.
    pub(super) fn open_save_conflict_dialog(
        &mut self,
        key: SharedString,
        draft: Bytes,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server_state = self.server_state.clone();
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
        let message = t!("editor.save_conflict_body", key = key.as_ref(), locale = locale).to_string();
        ZedisDialog::new_alert(i18n_editor(cx, "save_conflict_title"), message)
            .danger()
            .ok_text(i18n_editor(cx, "save_conflict_overwrite"))
            .cancel_text(i18n_common(cx, "cancel"))
            .ok_shortcut(humanize_keystroke("secondary-enter"))
            .on_ok(move |_, window, cx| {
                let (key, draft) = (key.clone(), draft.clone());
                server_state.update(cx, move |state, cx| {
                    state.update_value_bytes(key, draft.to_vec(), true, cx);
                });
                window.close_dialog(cx);
                true
            })
            .open(window, cx);
    }

    /// Push a non-auto-hiding warning notification after `DELEX … IFDEQ` sees
    /// concurrent changes on the server, offering `"Delete anyway"` through the
    /// normal delete confirmation (`danger_confirm.rs`).
    pub(super) fn push_delete_conflict_notification(&self, key: SharedString, window: &mut Window, cx: &mut App) {
        let server_state = self.server_state.clone();
        let message = i18n_editor(cx, "delete_conflict_notice");
        let action_label = i18n_editor(cx, "delete_conflict_anyway");
        let notification = Notification::warning(message)
            .id1::<DeleteConflictNotification>(key.clone())
            .action(move |_notification, _window, cx| {
                let server_state = server_state.clone();
                let key = key.clone();
                Button::new(DELETE_CONFLICT_ANYWAY_BUTTON_ID)
                    .outline()
                    .xsmall()
                    .label(action_label.clone())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.dismiss(window, cx);
                        let server_state = server_state.clone();
                        let key = key.clone();
                        window.defer(cx, move |window, cx| {
                            open_delete_anyway_flow(server_state, key, window, cx);
                        });
                    }))
            });
        window.push_notification(notification, cx);
    }

    /// Open the cross-server "copy to…" dialog for the selected key. On OK
    /// the chosen target server / db (and overwrite flag) drive `run_copy`.
    pub(super) fn open_copy_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.server_state.read(cx);
        let source_id = state.server_id().to_string();
        let source_db = state.db();
        let Some(key) = state.key() else {
            return;
        };
        if get_servers().map(|s| s.is_empty()).unwrap_or(true) {
            return;
        }
        let view = cx.new(|cx| {
            ZedisCopyKeyDialog::new(
                source_id.clone().into(),
                source_db,
                CopyDialogPurpose::CopyKey,
                window,
                cx,
            )
        });
        let view_child = view.clone();
        let view_ok = view.clone();
        let editor = cx.entity().downgrade();
        let source_id_ok = source_id.clone();
        let key_ok = key.clone();
        ZedisDialog::new(i18n_copy(cx, "title"))
            .w(px(460.))
            .ok_text(i18n_copy(cx, "copy"))
            .cancel_text(i18n_common(cx, "cancel"))
            .button_props(
                dialog_button_props(cx)
                    .ok_text(i18n_copy(cx, "copy"))
                    .cancel_text(i18n_common(cx, "cancel")),
            )
            .child(move || view_child.clone())
            .on_ok(move |_, window, cx| {
                let Some(target_id) = view_ok.read(cx).target_server_id() else {
                    return false;
                };
                let target_db = view_ok.read(cx).target_db(cx);
                let conflict = view_ok.read(cx).conflict();
                if let Some(editor) = editor.upgrade() {
                    let req = CopyRequest {
                        source_id: source_id_ok.clone(),
                        source_db,
                        target_id,
                        target_db,
                        key: key_ok.clone(),
                        conflict,
                    };
                    editor.update(cx, move |this, cx| this.run_copy(req, window, cx));
                }
                true
            })
            .open(window, cx);
    }

    /// Open the absolute-expiry picker (`EXPIREAT`). The dialog composes a
    /// calendar date and a typed time into one instant and previews it; the
    /// OK path re-checks that instant rather than trusting the preview,
    /// because a dialog left open across midnight would otherwise submit a
    /// deadline that has since passed — and a past `EXPIREAT` deletes the key.
    pub(super) fn open_expire_at_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.server_state.read(cx);
        let Some(key) = state.key() else {
            return;
        };
        let current = state.value().and_then(|value| value.expire_at).filter(|at| *at > 0);
        let view = cx.new(|cx| ZedisExpireAtDialog::new(current, window, cx));
        let view_child = view.clone();
        let view_ok = view.clone();
        let editor = cx.entity().downgrade();
        ZedisDialog::new(i18n_expire_at(cx, "title"))
            .w(px(420.))
            .ok_text(i18n_expire_at(cx, "apply"))
            .cancel_text(i18n_common(cx, "cancel"))
            .button_props(
                dialog_button_props(cx)
                    .ok_text(i18n_expire_at(cx, "apply"))
                    .cancel_text(i18n_common(cx, "cancel")),
            )
            .child(move || view_child.clone())
            .on_ok(move |_, _window, cx| {
                let Some(at) = view_ok.read(cx).expire_at(cx).filter(|at| *at > unix_ts()) else {
                    // The preview already says why; keep the dialog open
                    // rather than closing on a value that cannot be sent.
                    return false;
                };
                if let Some(editor) = editor.upgrade() {
                    let key = key.clone();
                    editor.update(cx, move |this, cx| {
                        this.server_state.update(cx, move |state, cx| {
                            state.update_key_expire_at(key, at, cx);
                        });
                    });
                }
                true
            })
            .open(window, cx);
    }

    /// Open the cross-server diff picker (the copy dialog reused as a pure
    /// server / db picker). On OK, diff this server's value of the key against
    /// the same key on the chosen server.
    pub(super) fn open_diff_with_server_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.server_state.read(cx);
        let source_id = state.server_id().to_string();
        let source_db = state.db();
        let Some(key) = state.key() else {
            return;
        };
        if get_servers().map(|s| s.is_empty()).unwrap_or(true) {
            return;
        }
        let view = cx
            .new(|cx| ZedisCopyKeyDialog::new(source_id.into(), source_db, CopyDialogPurpose::PickServer, window, cx));
        let view_child = view.clone();
        let view_ok = view.clone();
        let editor = cx.entity().downgrade();
        let key_ok = key.clone();
        ZedisDialog::new(i18n_editor(cx, "diff_with_server"))
            .w(px(460.))
            .ok_text(i18n_editor(cx, "diff_with_server"))
            .cancel_text(i18n_common(cx, "cancel"))
            .button_props(
                dialog_button_props(cx)
                    .ok_text(i18n_editor(cx, "diff_with_server"))
                    .cancel_text(i18n_common(cx, "cancel")),
            )
            .child(move || view_child.clone())
            .on_ok(move |_, _window, cx| {
                let Some(target_id) = view_ok.read(cx).target_server_id() else {
                    return false;
                };
                let target_db = view_ok.read(cx).target_db(cx);
                if let Some(editor) = editor.upgrade() {
                    let key = key_ok.clone();
                    editor.update(cx, move |this, cx| {
                        this.run_cross_server_diff(target_id, target_db, key, cx)
                    });
                }
                true
            })
            .open(window, cx);
    }

    /// Fetch the same key's value from `target_id`/`target_db` and open the
    /// diff view: the other server's value (left) vs this server's (right).
    /// String keys only — non-string keys have no bytes editor to diff.
    pub(super) fn run_cross_server_diff(
        &mut self,
        target_id: SharedString,
        target_db: usize,
        key: SharedString,
        cx: &mut Context<Self>,
    ) {
        let Some(bytes_editor) = self.bytes_editor.clone() else {
            self.server_state.update(cx, |s, cx| {
                s.emit_warning_notification(i18n_editor(cx, "diff_string_only"), cx);
            });
            return;
        };
        // Snapshot this server's current bytes for the right pane.
        let current_bytes: bytes::Bytes = bytes_editor.update(cx, |state, cx| match state.value_bytes_for_save(cx) {
            Some(Ok(b)) => bytes::Bytes::from(b),
            Some(Err(_)) | None => bytes::Bytes::from(state.value(cx).to_string()),
        });
        let is_json = self
            .server_state
            .read(cx)
            .value()
            .map(|v| v.is_redis_json())
            .unwrap_or(false);
        let target_name: SharedString = get_server(&target_id)
            .map(|s| s.name.into())
            .unwrap_or_else(|_| target_id.clone());
        let label: SharedString = format!("{target_name} / db{target_db}").into();
        cx.spawn(async move |this, cx| {
            let fetched = async { key_bytes(&ServerDb::new(&*target_id, target_db), &key).await }.await;
            let _ = this.update(cx, move |this, cx| match fetched {
                // Another key is open now: this diff is of a key that is no
                // longer on screen, against a snapshot of it that is not the
                // editor's any more. Drop it rather than open it over the new
                // key.
                Ok(_) if this.server_state.read(cx).key().as_ref() != Some(&key) => {}
                Ok(other_bytes) => {
                    let session = DiffSession {
                        history_idx: 0,
                        reference_bytes: bytes::Bytes::from(other_bytes),
                        reference_at: 0,
                        current_bytes,
                        is_json,
                        reference_label: Some(label),
                    };
                    let editor_weak = cx.entity().downgrade();
                    let on_close: DiffCloseCallback = std::sync::Arc::new(move |_w, cx| {
                        if let Some(editor) = editor_weak.upgrade() {
                            editor.update(cx, |this, cx| this.close_diff_session(cx));
                        }
                    });
                    let view = cx.new(|cx| ZedisValueDiff::new(session.clone(), on_close, cx));
                    this.diff_session = Some(session);
                    this.diff_view = Some(view);
                    cx.notify();
                }
                Err(e) => this.server_state.update(cx, |s, cx| {
                    s.emit_error_notification(format!("{}: {e}", i18n_editor(cx, "diff_with_server")).into(), cx);
                }),
            });
        })
        .detach();
    }

    /// Copy the key to another server / db and say how it went.
    ///
    /// Between two servers it is checked first (`copy_preflight`, ADR 16):
    /// a key the target cannot take as a `DUMP` — another product, an older
    /// version — is re-created by type, and what that would leave behind (a
    /// stream's consumer groups, a hash's field TTLs) is put to the user
    /// before anything is written. Within one server there is nothing to ask:
    /// it reads its own payloads.
    pub(super) fn run_copy(&mut self, req: CopyRequest, window: &mut Window, cx: &mut Context<Self>) {
        if req.source_id == req.target_id.as_ref() {
            self.copy_without_check(req, cx);
            return;
        }
        let source = ServerDb::new(req.source_id.clone(), req.source_db);
        let target = ServerDb::new(req.target_id.to_string(), req.target_db);
        let key = req.key.to_string();
        cx.spawn_in(window, async move |this, cx| {
            let checked = copy_preflight(&source, &target, &key).await;
            let _ = this.update_in(cx, move |this, window, cx| match checked {
                Ok(Some(check)) => this.copy_checked(req, check, window, cx),
                Ok(None) => this.report_copy(&req, Ok(None), None, cx),
                Err(e) => this.report_copy(&req, Err(e.to_string()), None, cx),
            });
        })
        .detach();
    }

    /// What the check found decides: a key that cannot travel at all is
    /// refused here, one that loses something is asked about, and one that
    /// loses nothing is copied from the check's own `DUMP`.
    fn copy_checked(&mut self, req: CopyRequest, check: CopyPreflight, window: &mut Window, cx: &mut Context<Self>) {
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
        if let Some(CopyLoss::Uncopyable { key_type }) = check
            .losses
            .iter()
            .find(|loss| matches!(loss, CopyLoss::Uncopyable { .. }))
        {
            let message: SharedString = rust_i18n::t!(
                "copy.cannot_recreate",
                target = &check.target,
                source = &check.source,
                key_type = key_type,
                locale = &locale
            )
            .to_string()
            .into();
            self.server_state
                .update(cx, |state, cx| state.emit_error_notification(message, cx));
            return;
        }
        if check.losses.is_empty() {
            let source = ServerDb::new(req.source_id.clone(), req.source_db);
            let target = ServerDb::new(req.target_id.to_string(), req.target_db);
            cx.spawn(async move |this, cx| {
                let status = check.copy(&source, &target, req.conflict).await;
                let _ = this.update(cx, |this, cx| {
                    this.report_copy(&req, status.map(Some).map_err(|e| e.to_string()), Some(&check), cx);
                });
            })
            .detach();
            return;
        }
        let mut body = rust_i18n::t!(
            "copy.recreate_body",
            target = &check.target,
            source = &check.source,
            locale = &locale
        )
        .to_string();
        for loss in &check.losses {
            body.push_str("\n• ");
            body.push_str(&loss_line(loss, &locale));
        }
        let editor = cx.entity().downgrade();
        ZedisDialog::new_alert(i18n_copy(cx, "recreate_title"), body)
            .button_props(
                dialog_button_props(cx)
                    .ok_text(i18n_copy(cx, "copy"))
                    .cancel_text(i18n_common(cx, "cancel")),
            )
            .on_ok(move |_, _window, cx| {
                if let Some(editor) = editor.upgrade() {
                    let (req, check) = (req.clone(), check.clone());
                    editor.update(cx, move |this, cx| this.copy_confirmed(req, check, cx));
                }
                true
            })
            .open(window, cx);
    }

    /// The copy someone agreed to after reading what it leaves behind. It
    /// dumps the key again: it may have changed while the question was up.
    fn copy_confirmed(&mut self, req: CopyRequest, check: CopyPreflight, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let result = copy_key(
                req.source_id.clone(),
                req.source_db,
                req.target_id.to_string(),
                req.target_db,
                req.key.to_string(),
                req.conflict,
            )
            .await
            .map_err(|e| e.to_string());
            let _ = this.update(cx, |this, cx| this.report_copy(&req, result, Some(&check), cx));
        })
        .detach();
    }

    /// A copy within one server: `DUMP` and `RESTORE`, nothing to check.
    fn copy_without_check(&mut self, req: CopyRequest, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let result = copy_key(
                req.source_id.clone(),
                req.source_db,
                req.target_id.to_string(),
                req.target_db,
                req.key.to_string(),
                req.conflict,
            )
            .await
            .map_err(|e| e.to_string());
            let _ = this.update(cx, |this, cx| this.report_copy(&req, result, None, cx));
        })
        .detach();
    }

    /// Say how a copy went. A key re-created by type says so, and names
    /// what it left behind — it used to read "Copied" like any other.
    fn report_copy(
        &mut self,
        req: &CopyRequest,
        result: Result<Option<RestoreStatus>, String>,
        check: Option<&CopyPreflight>,
        cx: &mut Context<Self>,
    ) {
        let target_name: SharedString = get_server(&req.target_id)
            .map(|s| s.name.into())
            .unwrap_or_else(|_| req.target_id.clone());
        let title: SharedString = format!("{target_name} / db{}", req.target_db).into();
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
        let recreated: SharedString = match check.map(|check| check.losses.as_slice()).unwrap_or_default() {
            [] => i18n_copy(cx, "done_recreated"),
            losses => {
                let lost: Vec<String> = losses.iter().map(|loss| loss_line(loss, &locale)).collect();
                rust_i18n::t!("copy.done_recreated_lost", lost = lost.join("; "), locale = &locale)
                    .to_string()
                    .into()
            }
        };
        self.server_state.update(cx, |state, cx| match result {
            Ok(Some(RestoreStatus::Written)) => state.emit_success_notification(title, i18n_copy(cx, "done"), cx),
            Ok(Some(RestoreStatus::Recreated)) => state.emit_success_notification(title, recreated, cx),
            Ok(Some(RestoreStatus::Skipped)) => state.emit_warning_notification(i18n_copy(cx, "skipped"), cx),
            Ok(None) => state.emit_warning_notification(i18n_copy(cx, "key_gone"), cx),
            Ok(Some(RestoreStatus::Failed(msg))) => state.emit_error_notification(copy_failure_message(cx, &msg), cx),
            Err(e) => state.emit_error_notification(copy_failure_message(cx, &e), cx),
        });
    }
}

/// One thing a key re-created by type leaves behind, as a line of the
/// question and of the result.
fn loss_line(loss: &CopyLoss, locale: &str) -> String {
    match loss {
        CopyLoss::ConsumerGroups(count) => rust_i18n::t!("copy.loss_groups", count = count, locale = locale),
        CopyLoss::FieldTtls {
            count,
            all_checked: true,
        } => rust_i18n::t!("copy.loss_field_ttls", count = count, locale = locale),
        CopyLoss::FieldTtls {
            count,
            all_checked: false,
        } => rust_i18n::t!("copy.loss_field_ttls_more", count = count, locale = locale),
        CopyLoss::Uncopyable { key_type } => {
            rust_i18n::t!("copy.loss_whole_key", key_type = key_type, locale = locale)
        }
    }
    .to_string()
}

/// Route `"Delete anyway"` through the normal single-key confirmation (`danger_confirm.rs`),
/// re-prompting the write-lock typed confirmation first if a locked write window closed.
fn open_delete_anyway_flow(
    server_state: Entity<ZedisServerState>,
    key: SharedString,
    window: &mut Window,
    cx: &mut App,
) {
    let (can_delete, gate, server_id, db) = server_state.read_with(cx, |state, _| {
        (
            state.can(Capability::DeleteKey),
            state.write_gate(),
            state.server_id().to_string(),
            state.db(),
        )
    });
    if can_delete {
        let state_for_ok = server_state.clone();
        let key_for_ok = key.clone();
        confirm_delete_key(&server_id, &key, window, cx, move |_window, cx| {
            let key = key_for_ok.clone();
            state_for_ok.update(cx, |state, cx| {
                state.delete_key(key, cx);
            });
        });
        return;
    }
    if gate == WriteGate::Locked
        && let Ok(server) = get_server(&server_id)
    {
        let state_for_unlock = server_state.clone();
        confirm_dangerous_command(
            &server,
            db,
            &DangerKind::WriteLocked,
            None,
            window,
            cx,
            move |window, cx| {
                state_for_unlock.update(cx, |state, cx| state.unlock_writes(cx));
                let state_after = state_for_unlock.clone();
                let key = key.clone();
                window.defer(cx, move |window, cx| {
                    open_delete_anyway_flow(state_after, key, window, cx);
                });
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{DELETE_CONFLICT_ANYWAY_BUTTON_ID, RENAME_INPUT_ID, ZedisEditor};
    use crate::connection::{RedisServer, ScriptedRespCarrier, register_test_server, resp_array, resp_bulk};
    use crate::states::{ServerEvent, ZedisServerState, i18n_editor};
    use crate::test_support::{hold_the_server_list, init_ui};
    use gpui::{AppContext, Role, TestAppContext, px, size};
    use gpui_kit::component::{Root, WindowExt};
    use gpui_kit::test::TestWindowExt;
    use std::cell::Cell;
    use std::net::TcpListener;
    use std::rc::Rc;
    use std::time::{Duration, Instant as WallInstant};
    use zedis_core::value_digest;

    /// The rename dialog opens ready to type over the name: the field holds
    /// the key's name and the focus. It used to be focused *before* the
    /// dialog opened, which takes the focus for itself — the name could not
    /// be typed over until the field was clicked.
    #[gpui::test]
    fn the_rename_dialog_opens_with_its_field_focused(cx: &mut TestAppContext) {
        init_ui(cx);
        // A selected key and no server: the dialog needs only the name, and
        // the load that selecting starts finds no such entry and gives up.
        let server_state = cx.new(|_| ZedisServerState::default());
        server_state.update(cx, |state, cx| state.select_key("user:1".into(), cx));

        let mut editor = None;
        let handle = cx.open_window(size(px(900.), px(600.)), |window, cx| {
            let view = cx.new(|cx| ZedisEditor::new(server_state.clone(), window, cx));
            editor = Some(view.clone());
            Root::new(view, window, cx)
        });
        let editor = editor.expect("the window built the editor");

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(RENAME_INPUT_ID).is_none(), "no dialog yet");
            editor.update(cx, |editor, cx| editor.open_rename_dialog(window, cx));
        })
        .expect("the window is open");
        // Opening a dialog and focusing a field are both deferred: they
        // happen once the update that asked for them has returned.
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let field = window.find(RENAME_INPUT_ID);
            assert_eq!(field.value(), Some("user:1"));
            assert_eq!(field.focused(), Some(true));

            // And typing goes into it, with no click first.
            window.input("0", cx);
            assert_eq!(window.find(RENAME_INPUT_ID).value(), Some("user:10"));
        })
        .expect("the window is open");
    }

    #[gpui::test]
    fn guarded_delete_conflict_reloads_notifies_and_delete_anyway_confirms_plain_del(cx: &mut TestAppContext) {
        init_ui(cx);
        cx.executor().allow_parking();
        let _lock = hold_the_server_list();
        let port = TcpListener::bind("127.0.0.1:0")
            .and_then(|l| l.local_addr())
            .expect("bind")
            .port();
        let carrier = ScriptedRespCarrier::standalone("8.6.1");
        carrier.on_command(&["DBSIZE"], b":1\r\n".to_vec());
        carrier.on_command(
            &["SCAN"],
            resp_array(&[&resp_bulk(b"0"), &resp_array(&[&resp_bulk(b"doc:1")])]),
        );
        carrier.on_command(&["TYPE", "doc:1"], b"+string\r\n".to_vec());
        carrier.on_command(&["TTL", "doc:1"], b":-1\r\n".to_vec());
        carrier.on_command(&["STRLEN", "doc:1"], b":6\r\n".to_vec());
        carrier.on_command(&["GET", "doc:1"], resp_bulk(b"v1-old"));
        // Guarded DELEX fails because another writer updated doc:1.
        carrier.on_command(
            &["DELEX", "doc:1", "IFDEQ", &value_digest(b"v1-old")],
            b":0\r\n".to_vec(),
        );
        carrier.on_command(&["DEL", "doc:1"], b":1\r\n".to_vec());
        let guard = register_test_server(
            RedisServer {
                port,
                ..Default::default()
            },
            carrier.clone(),
        );
        let server_id = guard.server_id().to_string();

        let server_state = cx.new(|_| ZedisServerState::default());
        server_state.update(cx, |state, cx| state.select(server_id.into(), 0, cx));
        let deadline = WallInstant::now() + Duration::from_secs(10);
        loop {
            cx.run_until_parked();
            if server_state.read_with(cx, |s, _| !s.version().is_empty() && !s.is_busy() && !s.scanning())
                || WallInstant::now() >= deadline
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }

        let conflict_seen = Rc::new(Cell::new(false));
        let flag = conflict_seen.clone();
        let _sub = cx.update(|cx| {
            cx.subscribe(&server_state, move |_, event: &ServerEvent, _| {
                if matches!(event, ServerEvent::ValueDeleteConflict { .. }) {
                    flag.set(true);
                }
            })
        });

        let mut view = None;
        let handle = cx.open_window(size(px(960.), px(640.)), |window, cx| {
            let editor = cx.new(|cx| ZedisEditor::new(server_state.clone(), window, cx));
            view = Some(editor.clone());
            Root::new(editor, window, cx)
        });
        let _editor = view.expect("editor built");

        server_state.update(cx, |state, cx| state.select_key("doc:1".into(), cx));
        let load_deadline = WallInstant::now() + Duration::from_secs(10);
        loop {
            cx.run_until_parked();
            let loaded = server_state.read_with(cx, |s, _| {
                s.value()
                    .and_then(|v| v.bytes_value())
                    .is_some_and(|b| b.bytes.as_ref() == b"v1-old")
            });
            if loaded || WallInstant::now() >= load_deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }

        // Now server moves to v2-new and editor tries guarded delete -> DELEX returns 0.
        carrier.on_command(&["GET", "doc:1"], resp_bulk(b"v2-new"));
        server_state.update(cx, |state, cx| state.delete_select_key("doc:1".into(), cx));
        let conflict_deadline = WallInstant::now() + Duration::from_secs(10);
        loop {
            cx.run_until_parked();
            let reloaded = server_state.read_with(cx, |s, _| {
                s.value()
                    .and_then(|v| v.bytes_value())
                    .is_some_and(|b| b.bytes.as_ref() == b"v2-new")
            });
            if reloaded || WallInstant::now() >= conflict_deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(conflict_seen.get(), "ValueDeleteConflict event must be emitted");

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("key-editor").role(), Some(Role::Region));
            let notices = window.notifications(cx);
            assert!(!notices.is_empty(), "delete conflict notification should be shown");
            assert!(window.find(DELETE_CONFLICT_ANYWAY_BUTTON_ID).visible());
            assert_eq!(
                window.find(DELETE_CONFLICT_ANYWAY_BUTTON_ID).label(),
                Some(i18n_editor(cx, "delete_conflict_anyway").as_ref())
            );
            window.click(DELETE_CONFLICT_ANYWAY_BUTTON_ID, cx);
        })
        .expect("window open");
        cx.run_until_parked();

        // Clicking "Delete anyway" opens the normal delete confirm dialog; confirming sends plain DEL.
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.has_active_dialog(cx), "delete confirm dialog must open");
            window.click("zedis-dialog-ok", cx);
        })
        .expect("window open");
        let del_deadline = WallInstant::now() + Duration::from_secs(10);
        loop {
            cx.run_until_parked();
            let deleted = carrier
                .recorded_commands()
                .iter()
                .any(|args| args.first().map(String::as_str) == Some("DEL"));
            if deleted || WallInstant::now() >= del_deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let cmds = carrier.recorded_commands();
        assert!(
            cmds.iter().any(|a| a.first().map(String::as_str) == Some("DELEX")),
            "expected initial guarded DELEX: {cmds:?}"
        );
        assert!(
            cmds.iter().any(|a| a.first().map(String::as_str) == Some("DEL")),
            "expected plain DEL after Delete anyway confirm: {cmds:?}"
        );
        server_state.read_with(cx, |s, _| {
            assert!(s.keys().get("doc:1").is_none(), "doc:1 removed after plain DEL");
        });
    }
}
