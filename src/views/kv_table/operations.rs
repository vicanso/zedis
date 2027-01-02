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

//! Row and table operations for [`ZedisKvTable`]: CSV export,
//! add / remove / filter, type-native key ops, and the row right-click menu.

use super::*;
use crate::states::{StreamRefPolicy, escalate_dangerous_body, i18n_stream_editor};
use gpui::rems;
use gpui_kit::component::IndexPath;
use gpui_kit::component::select::{Select, SelectItem};

pub(super) const STREAM_DELETE_POLICY_SELECT_ID: &str = "stream-delete-policy-select";

#[derive(Clone)]
struct StreamPolicyOption {
    policy: StreamRefPolicy,
}

impl StreamPolicyOption {
    fn hint_key(policy: StreamRefPolicy) -> &'static str {
        match policy {
            StreamRefPolicy::KeepRef => "delete_policy_keepref_hint",
            StreamRefPolicy::DelRef => "delete_policy_delref_hint",
            StreamRefPolicy::Acked => "delete_policy_acked_hint",
        }
    }
}

impl SelectItem for StreamPolicyOption {
    type Value = StreamRefPolicy;

    fn title(&self) -> SharedString {
        self.policy.word().into()
    }

    fn value(&self) -> &Self::Value {
        &self.policy
    }
}

/// View entity for the stream entry delete confirm body when the server supports
/// `XDELEX` reference policies (`KEEPREF`, `DELREF`, `ACKED`).
pub(super) struct StreamDeleteConfirmBody {
    message: SharedString,
    policy_select: Entity<SelectState<Vec<StreamPolicyOption>>>,
    _subscription: Subscription,
}

impl StreamDeleteConfirmBody {
    fn new(message: SharedString, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let options = vec![
            StreamPolicyOption {
                policy: StreamRefPolicy::KeepRef,
            },
            StreamPolicyOption {
                policy: StreamRefPolicy::DelRef,
            },
            StreamPolicyOption {
                policy: StreamRefPolicy::Acked,
            },
        ];
        let policy_select = cx.new(|cx| SelectState::new(options, Some(IndexPath::new(0)), window, cx));
        let subscription = cx.subscribe(
            &policy_select,
            |_, _, event: &SelectEvent<Vec<StreamPolicyOption>>, cx| {
                if matches!(event, SelectEvent::Confirm(_)) {
                    cx.notify();
                }
            },
        );
        Self {
            message,
            policy_select,
            _subscription: subscription,
        }
    }

    pub(super) fn selected_policy(&self, cx: &App) -> StreamRefPolicy {
        self.policy_select
            .read(cx)
            .selected_value()
            .copied()
            .unwrap_or_default()
    }
}

impl Render for StreamDeleteConfirmBody {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let selected = self.selected_policy(cx);
        v_flex()
            .gap_3()
            .w_full()
            .child(Label::new(self.message.clone()).text_sm().whitespace_normal())
            .child(
                v_flex()
                    .gap_1()
                    .w_full()
                    .child(
                        Label::new(i18n_stream_editor(cx, "trim_policy_label"))
                            .text_xs()
                            .text_color(muted),
                    )
                    .child(Select::new(&self.policy_select).id(STREAM_DELETE_POLICY_SELECT_ID))
                    .child(
                        Label::new(i18n_stream_editor(cx, StreamPolicyOption::hint_key(selected)))
                            .text_xs()
                            .text_color(muted)
                            .whitespace_normal(),
                    ),
            )
    }
}

impl ZedisKvTable {
    /// Export the currently-loaded rows to a CSV file via `export_to_file`.
    pub(super) fn export_csv(&mut self, cx: &mut Context<Self>) {
        if self.items_count == 0 || !Capability::ExportCsv.allowed(self.readonly) {
            return;
        }
        let headers: Vec<&str> = self.columns.iter().map(|c| c.name.as_ref()).collect();
        let rows: Vec<Vec<String>> = (0..self.items_count)
            .map(|r| {
                (0..self.columns.len())
                    .map(|c| self.projection.get(r, c + 1).map(|s| s.to_string()).unwrap_or_default())
                    .collect()
            })
            .collect();
        let csv = build_csv(&headers, &rows);

        let key = self.server_state.read(cx).key().unwrap_or_default();
        let safe: String = key
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let suggested = format!("{}.csv", if safe.is_empty() { "export" } else { safe.as_str() });

        let success: SharedString = if self.done {
            i18n_common(cx, "csv_exported")
        } else {
            format!(
                "{} ({} / {})",
                i18n_common(cx, "csv_exported"),
                self.items_count,
                self.total_count
            )
            .into()
        };
        let error = i18n_common(cx, "csv_export_failed");
        export_to_file(
            cx,
            self.server_state.clone(),
            csv.into_bytes(),
            &suggested,
            success,
            error,
        );
    }

    pub(super) fn handle_add_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.server_state.read(cx).is_write_locked() && self.base_mode.contains(KvTableMode::ADD) {
            let table = cx.entity().downgrade();
            confirm_unlock_writes(self.server_state.clone(), None, None, window, cx, move |window, cx| {
                if let Some(table) = table.upgrade() {
                    table.update(cx, |this, cx| this.handle_add_row(window, cx));
                }
            });
            return;
        }
        if !self.mode.contains(KvTableMode::ADD) {
            return;
        }
        if self.is_form_dirty(cx) {
            let table = cx.entity().downgrade();
            confirm_discard_unsaved_edits(window, cx, move |window, cx| {
                let Some(table) = table.upgrade() else {
                    return;
                };
                table.update(cx, |this, cx| this.open_add_row_confirmed(window, cx));
            });
        } else {
            self.open_add_row_confirmed(window, cx);
        }
    }

    fn open_add_row_confirmed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.edit_row = Some(usize::MAX);
        self.list_push_mode_state.update(cx, |state, _| {
            *state = 0;
        });
        let mut focused = false;
        self.value_states.iter().for_each(|(index, state)| {
            let auto_created = self
                .columns
                .get(*index)
                .map(|column| column.auto_created)
                .unwrap_or(false);

            state.update(cx, |input, cx| {
                if !auto_created && !focused {
                    input.focus(window, cx);
                    focused = true;
                }
                input.set_value(SharedString::default(), window, cx);
            });
        });
        self.editor_form = None;
        self.editor_form_subscription = None;
        self.original_values.clear();
        self.sync_form_dirty(cx);
        cx.notify();
    }

    /// Clears the keyword box and shows every loaded row again.
    pub fn clear_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let has_active_filter = !self.applied_keyword.is_empty() || self.projection.has_active_keyword();
        if !has_active_filter {
            self.keyword_state
                .update(cx, |input, cx| input.set_value(SharedString::default(), window, cx));
            return;
        }
        if !self.is_adding_row() && self.is_form_dirty(cx) {
            let table = cx.entity().downgrade();
            confirm_discard_unsaved_edits(window, cx, move |window, cx| {
                let Some(table) = table.upgrade() else {
                    return;
                };
                table.update(cx, |this, cx| {
                    this.keyword_state
                        .update(cx, |input, cx| input.set_value(SharedString::default(), window, cx));
                    this.handle_filter(cx);
                    this.sync_form_dirty(cx);
                    cx.notify();
                });
            });
        } else {
            self.keyword_state
                .update(cx, |input, cx| input.set_value(SharedString::default(), window, cx));
            self.handle_filter(cx);
            self.sync_form_dirty(cx);
        }
    }

    /// Selects `row_ix` and scrolls it into view.
    pub fn select_row(&mut self, row_ix: usize, cx: &mut Context<Self>) {
        self.table_state
            .update(cx, |state, cx| state.set_selected_row(row_ix, cx));
    }

    /// Filter rows interactively, confirming before discarding unsaved edits in an open edit drawer.
    pub(super) fn request_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.mode.contains(KvTableMode::FILTER) {
            return;
        }
        if !self.is_adding_row() && self.is_form_dirty(cx) {
            let table = cx.entity().downgrade();
            confirm_discard_unsaved_edits(window, cx, move |_window, cx| {
                let Some(table) = table.upgrade() else {
                    return;
                };
                table.update(cx, |this, cx| {
                    this.handle_filter(cx);
                    this.sync_form_dirty(cx);
                    cx.notify();
                });
            });
        } else {
            self.handle_filter(cx);
            self.sync_form_dirty(cx);
        }
    }

    /// Clears active keyword and ZSet score filters from empty-state actions.
    pub(super) fn clear_filter_and_score(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.keyword_state.read(cx).value().is_empty() || !self.applied_keyword.is_empty() {
            self.clear_filter(window, cx);
        }
        if self.projection.key_type() == KeyType::Zset && self.server_state.read(cx).zset_score_range().is_some() {
            self.server_state
                .update(cx, |state, cx| state.clear_zset_score_filter(cx));
        }
    }

    /// Triggers the next collection page load and updates `loading` state.
    pub(super) fn request_load_more(&mut self, cx: &mut Context<Self>) -> bool {
        if self.loading || !self.dispatch_load_more(cx) {
            return false;
        }
        self.loading = true;
        cx.notify();
        true
    }

    pub(super) fn empty_state_snapshot(&self, cx: &App) -> KvEmptyState {
        let server_state = self.server_state.read(cx);
        let has_score_range = self.projection.key_type() == KeyType::Zset && server_state.zset_score_range().is_some();
        let keyword = self
            .projection
            .filter_keyword()
            .filter(|kw| !kw.is_empty())
            .cloned()
            .unwrap_or_else(|| self.applied_keyword.clone());
        let is_write_locked = server_state.is_write_locked() && self.base_mode.contains(KvTableMode::ADD);
        KvEmptyState {
            has_filter: !keyword.is_empty() || has_score_range,
            keyword,
            can_add: self.mode.contains(KvTableMode::ADD),
            is_write_locked,
            loading: self.loading,
        }
    }

    /// Triggers a filter operation using the current keyword from the input field.
    pub(super) fn handle_filter(&mut self, cx: &mut Context<Self>) {
        if !self.mode.contains(KvTableMode::FILTER) {
            return;
        }

        let keyword = self.keyword_state.read(cx).value();
        self.table_state.update(cx, |state, _| {
            state.delegate_mut().reset_client_filter_auto_loads();
        });
        if !self.dispatch_filter(keyword.clone(), cx) {
            self.loading = false;
            self.table_state
                .update(cx, |state, _| state.delegate_mut().clear_processing());
            return;
        }
        self.applied_keyword = keyword;
        self.loading = !self.projection.spec().filters_client_side;
        if !self.is_adding_row() {
            self.close_row_editor();
            self.sync_form_dirty(cx);
        }
        self.table_state.update(cx, |state, _| {
            state.delegate_mut().clear_selection();
        });
    }

    /// The type-native operations this key type offers, or an empty list when none.
    pub(super) fn key_ops(&self) -> &'static [KeyOpAction] {
        if !Capability::MutateContainer.allowed(self.readonly) {
            return &[];
        }
        match self.projection.key_type() {
            KeyType::List => &[
                KeyOpAction::ListTrim,
                KeyOpAction::ListPopHead,
                KeyOpAction::ListPopTail,
            ],
            KeyType::Zset => &[
                KeyOpAction::ZsetIncrBy,
                KeyOpAction::ZsetPopMin,
                KeyOpAction::ZsetPopMax,
            ],
            KeyType::Hash => &[KeyOpAction::HashIncrBy],
            _ => &[],
        }
    }

    pub(super) fn open_key_op_dialog(&mut self, action: KeyOpAction, window: &mut Window, cx: &mut Context<Self>) {
        let Some(key) = self.server_state.read(cx).key() else {
            return;
        };
        open_key_op_dialog(self.server_state.clone(), key, action, window, cx);
    }

    pub(super) fn handle_remove_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.mode.contains(KvTableMode::REMOVE) {
            return;
        }
        let rows = self.table_state.read(cx).delegate().selected_rows();
        if rows.is_empty() {
            return;
        }
        let entity = cx.entity().clone();
        let table_state = self.table_state.clone();
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
        let message = t!("common.remove_selected_prompt", count = rows.len(), locale = locale).to_string();
        self.open_remove_confirm_dialog(message, window, cx, move |policy, window, cx| {
            entity.update(cx, |this, cx| {
                this.dispatch_remove_many_with_policy(&rows, policy, cx);
                this.edit_row = None;
            });
            table_state.update(cx, |state, _| state.delegate_mut().clear_selection());
            window.close_dialog(cx);
        });
    }

    pub(super) fn handle_remove_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row_ix) = self.edit_row else {
            return;
        };
        self.confirm_remove_row(row_ix, window, cx);
    }

    pub(super) fn row_menu(&self, cx: &App) -> KvRowMenu {
        let is_write_locked = self.server_state.read(cx).is_write_locked();
        let mutates = self
            .mode
            .intersects(KvTableMode::UPDATE | KvTableMode::REMOVE | KvTableMode::ADD);
        let editable = self.mode.contains(KvTableMode::UPDATE)
            && Capability::MutateContainer.allowed(self.readonly)
            && !self.projection.spec().readonly_on_edit;
        let removable = self.mode.contains(KvTableMode::REMOVE)
            || (is_write_locked && self.base_mode.contains(KvTableMode::REMOVE));
        let ttl = (editable
            || (is_write_locked
                && self.base_mode.contains(KvTableMode::UPDATE)
                && !self.projection.spec().readonly_on_edit))
            && self.projection.supports_row_ttl();
        KvRowMenu {
            openable: Capability::ViewEntry.allowed(self.readonly) || mutates,
            editable,
            removable,
            ttl,
        }
    }

    pub(super) fn run_row_action(&mut self, action: KvRowAction, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            KvRowAction::Open(row_ix) => self
                .table_state
                .update(cx, |state, cx| state.set_selected_row(row_ix, cx)),
            KvRowAction::Remove(row_ix) => self.confirm_remove_row(row_ix, window, cx),
            KvRowAction::SetTtl(row_ix) => {
                if self.server_state.read(cx).is_write_locked() {
                    let table = cx.entity().downgrade();
                    confirm_unlock_writes(self.server_state.clone(), None, None, window, cx, move |window, cx| {
                        if let Some(table) = table.upgrade() {
                            table.update(cx, |this, cx| {
                                this.run_row_action(KvRowAction::SetTtl(row_ix), window, cx)
                            });
                        }
                    });
                    return;
                }
                let name = self.projection.get(row_ix, PRIMARY_COL_IX).unwrap_or_default();
                let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
                let prompt = t!("kv_table.field_ttl_prompt", field = name, locale = locale).to_string();
                let entity = cx.entity().clone();
                open_ttl_dialog(
                    prompt.into(),
                    false,
                    move |secs, _, cx| {
                        entity.update(cx, |this, cx| this.dispatch_set_row_ttl(row_ix, Some(secs), cx));
                    },
                    window,
                    cx,
                );
            }
            KvRowAction::RemoveTtl(row_ix) => {
                if self.server_state.read(cx).is_write_locked() {
                    let table = cx.entity().downgrade();
                    confirm_unlock_writes(self.server_state.clone(), None, None, window, cx, move |window, cx| {
                        if let Some(table) = table.upgrade() {
                            table.update(cx, |this, cx| {
                                this.run_row_action(KvRowAction::RemoveTtl(row_ix), window, cx)
                            });
                        }
                    });
                    return;
                }
                self.dispatch_set_row_ttl(row_ix, None, cx);
            }
        }
    }

    pub(super) fn confirm_remove_row(&mut self, row_ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.server_state.read(cx).is_write_locked() && self.base_mode.contains(KvTableMode::REMOVE) {
            let table = cx.entity().downgrade();
            confirm_unlock_writes(self.server_state.clone(), None, None, window, cx, move |window, cx| {
                if let Some(table) = table.upgrade() {
                    table.update(cx, |this, cx| this.confirm_remove_row(row_ix, window, cx));
                }
            });
            return;
        }
        if !self.mode.contains(KvTableMode::REMOVE) {
            return;
        }
        let value = self.projection.get(row_ix, PRIMARY_COL_IX).unwrap_or_default();
        let entity = cx.entity().clone();

        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale();
        let message = t!(
            "common.remove_item_prompt",
            row = row_ix + 1,
            value = value,
            locale = locale
        )
        .to_string();
        self.open_remove_confirm_dialog(message, window, cx, move |policy, window, cx| {
            entity.update(cx, |this, cx| {
                this.dispatch_remove_with_policy(row_ix, policy, cx);
                this.edit_row = None;
            });
            window.close_dialog(cx);
        });
    }

    fn open_remove_confirm_dialog(
        &self,
        message: String,
        window: &mut Window,
        cx: &mut Context<Self>,
        on_confirm: impl Fn(Option<StreamRefPolicy>, &mut Window, &mut App) + 'static,
    ) {
        let title = i18n_common(cx, "remove_title");
        let server_id = self.server_state.read(cx).server_id().to_string();
        let message = escalate_dangerous_body(cx, &server_id, message);
        let with_stream_policy =
            self.projection.key_type() == KeyType::Stream && self.server_state.read(cx).supports_stream_ref_policies();
        if with_stream_policy {
            let body = cx.new(|cx| StreamDeleteConfirmBody::new(message, window, cx));
            let body_for_ok = body.clone();
            ZedisDialog::new(title)
                .alert()
                .icon(IconName::Info)
                .danger()
                .w(rems(28.).to_pixels(window.rem_size()))
                .ok_text(i18n_common(cx, "delete"))
                .cancel_text(i18n_common(cx, "cancel"))
                .ok_shortcut(humanize_keystroke("secondary-enter"))
                .child(move || body.clone())
                .on_ok(move |_, window, cx| {
                    let policy = body_for_ok.read(cx).selected_policy(cx);
                    on_confirm(Some(policy), window, cx);
                    true
                })
                .open(window, cx);
            return;
        }
        ZedisDialog::new_alert(title, message)
            .danger()
            .ok_text(i18n_common(cx, "delete"))
            .cancel_text(i18n_common(cx, "cancel"))
            .ok_shortcut(humanize_keystroke("secondary-enter"))
            .on_ok(move |_, window, cx| {
                on_confirm(None, window, cx);
                true
            })
            .open(window, cx);
    }
}
