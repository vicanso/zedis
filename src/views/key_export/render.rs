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

//! Render implementation for [`ZedisKeyExport`] (file download and
//! server-to-server copy UI).

use super::*;

impl Render for ZedisKeyExport {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let warning = theme.warning;
        let danger = theme.danger;
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
        let limit = format_size(MAX_EXPORT_BYTES as u64, DECIMAL);
        let hint = t!("migration.web_export_hint", limit = limit, locale = &locale).to_string();
        let total_count = self.keys.len();
        let filtered_count = self.export_keys(cx).count();
        let is_running = self.is_running();
        let is_copy = self.destination == Destination::Server;
        let target_is_source = self.target_is_source(cx);

        let destination_labels = vec![
            i18n_migration(cx, "destination_file").to_string(),
            i18n_migration(cx, "destination_server").to_string(),
        ];
        let destination_index = match self.destination {
            Destination::File => 0,
            Destination::Server => 1,
        };

        let status = match &self.phase {
            Phase::Idle => None,
            Phase::RunningFile { done, total, .. } => {
                let text = t!(
                    "migration.web_export_progress",
                    done = done,
                    total = total,
                    locale = &locale
                );
                let share = if *total == 0 {
                    0.
                } else {
                    *done as f32 * 100. / *total as f32
                };
                Some(
                    v_flex()
                        .gap_1()
                        .child(Progress::new("key-export-progress").value(share))
                        .child(Label::new(text.to_string()).text_xs().text_color(muted))
                        .into_any_element(),
                )
            }
            Phase::FinishedFile {
                exported,
                bytes,
                stopped_early,
            } => {
                let size = format_size(*bytes as u64, DECIMAL);
                let done = t!(
                    "migration.web_export_done",
                    count = exported,
                    size = size,
                    locale = &locale
                );
                let stopped = stopped_early.then(|| {
                    t!(
                        "migration.web_export_stopped",
                        limit = &limit,
                        count = exported,
                        locale = &locale
                    )
                    .to_string()
                });
                Some(
                    v_flex()
                        .gap_1()
                        .child(Label::new(done.to_string()).text_sm())
                        .children(stopped.map(|text| Label::new(text).text_xs().text_color(warning)))
                        .into_any_element(),
                )
            }
            Phase::RunningCopy {
                done,
                total,
                written,
                skipped,
                failed,
                bytes,
            } => {
                let share = if *total == 0 {
                    0.
                } else {
                    *done as f32 * 100. / *total as f32
                };
                let text = format!(
                    "{}: {} / {} ({}) · written {written}, skipped {skipped}, failed {failed}",
                    i18n_migration(cx, "phase_running"),
                    done,
                    total,
                    format_size(*bytes, DECIMAL),
                );
                Some(
                    v_flex()
                        .gap_1()
                        .child(Progress::new("key-export-copy-progress").value(share))
                        .child(Label::new(text).text_xs().text_color(muted))
                        .into_any_element(),
                )
            }
            Phase::FinishedCopy {
                written,
                skipped,
                failed,
                bytes,
                cancelled,
            } => {
                let phase_name = if *cancelled {
                    i18n_migration(cx, "phase_cancelled")
                } else {
                    i18n_migration(cx, "phase_finished")
                };
                let summary = format!(
                    "{phase_name}: {written} ({}) · skipped {skipped} · failed {failed}",
                    format_size(*bytes, DECIMAL),
                );
                Some(Label::new(summary).text_sm().into_any_element())
            }
            Phase::Failed(error) => Some(
                Label::new(error.clone())
                    .text_xs()
                    .text_color(danger)
                    .into_any_element(),
            ),
        };

        let copy_controls = is_copy.then(|| {
            let selected = self.target_server_id.clone();
            let mut server_row = h_flex().gap_2().flex_wrap();
            for (id, name) in &self.servers {
                let is_selected = selected.as_ref() == Some(id);
                let id_click = id.clone();
                let button = Button::new(SharedString::from(format!("key-export-target-{id}")))
                    .small()
                    .outline()
                    .selected(is_selected)
                    .label(name.clone())
                    .disabled(is_running);
                server_row = server_row.child(
                    button.on_click(cx.listener(move |this, _, _window, cx| this.select_target(id_click.clone(), cx))),
                );
            }
            let conflict_labels = vec![
                i18n_migration(cx, "conflict_skip").to_string(),
                i18n_migration(cx, "conflict_overwrite").to_string(),
                i18n_migration(cx, "conflict_abort").to_string(),
            ];
            let sample_lines = self.preview_sample();
            v_flex()
                .gap_2()
                .child(Label::new(i18n_copy(cx, "target_server")).text_sm())
                .child(server_row)
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(Label::new(i18n_copy(cx, "target_db")).text_sm())
                        .child(Input::new(&self.target_db_input).w(px(100.)).disabled(is_running))
                        .when(target_is_source, |this| {
                            this.child(
                                Label::new(i18n_migration(cx, "same_target_note"))
                                    .text_xs()
                                    .text_color(theme.yellow),
                            )
                        }),
                )
                .child(Label::new(i18n_migration(cx, "conflict_label")).text_sm())
                .child(
                    RadioGroup::horizontal("key-export-conflict")
                        .children(conflict_labels)
                        .selected_index(Some(self.conflict_mode.index()))
                        .disabled(is_running)
                        .on_click(cx.listener(|this, index, _window, cx| {
                            this.conflict_mode = ConflictMode::from_index(*index);
                            cx.notify();
                        })),
                )
                .child(Label::new(self.preview_summary(cx)).text_xs().text_color(muted))
                .when(!sample_lines.is_empty(), |this| {
                    this.child(
                        Label::new(i18n_migration(cx, "preview_sample_label"))
                            .text_xs()
                            .text_color(muted),
                    )
                    .child(sample_block(sample_lines, cx))
                })
                .child(
                    Label::new(i18n_copy(cx, "version_note"))
                        .text_xs()
                        .text_color(theme.yellow),
                )
        });

        let action_row = if is_copy {
            let can_copy = self.target_server_id.is_some() && !target_is_source && filtered_count > 0;
            let start_label = if matches!(self.phase, Phase::FinishedCopy { .. }) {
                "start_copy_again"
            } else {
                "start_copy"
            };
            let mut row = h_flex().w_full().gap_2().justify_end();
            if is_running || self.preview_running {
                row = row.child(
                    Button::new("key-export-cancel")
                        .small()
                        .danger()
                        .label(i18n_migration(cx, "cancel"))
                        .on_click(cx.listener(|this, _, _window, _cx| {
                            this.cancel.store(true, Ordering::Release);
                        })),
                );
            } else {
                row = row
                    .child(
                        Button::new("key-export-preview")
                            .small()
                            .outline()
                            .disabled(!can_copy)
                            .label(i18n_migration(cx, "preview_conflicts"))
                            .on_click(cx.listener(|this, _, _window, cx| this.preview_copy(cx))),
                    )
                    .child(
                        Button::new("key-export-start-copy")
                            .small()
                            .primary()
                            .disabled(!can_copy)
                            .label(i18n_migration(cx, start_label))
                            .on_click(cx.listener(|this, _, _window, cx| this.start_copy(cx))),
                    );
            }
            row
        } else {
            h_flex()
                .w_full()
                .gap_2()
                .flex_wrap()
                .justify_end()
                .child(self.export_button(Format::CommandScript, filtered_count, cx))
                .child(self.export_button(Format::Csv, filtered_count, cx))
                .child(self.export_button(Format::Json, filtered_count, cx))
                .child(self.export_button(Format::Binary, filtered_count, cx))
        };

        v_flex()
            .w_full()
            .gap_3()
            .child(Label::new(self.summary(cx)).text_sm())
            .when_some(self.destination_summary(cx), |this, text| {
                this.child(Label::new(text).text_xs().text_color(muted))
            })
            .child(
                v_flex()
                    .gap_1()
                    .child(Label::new(i18n_migration(cx, "destination_label")).text_sm())
                    .child(
                        RadioGroup::horizontal("key-export-destination")
                            .children(destination_labels)
                            .selected_index(Some(destination_index))
                            .disabled(is_running)
                            .on_click(cx.listener(|this, index, _window, cx| {
                                let destination = if *index == 1 {
                                    Destination::Server
                                } else {
                                    Destination::File
                                };
                                this.set_destination(destination, cx);
                            })),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(Label::new(i18n_migration(cx, "prefix_filter")).text_sm())
                    .child(Input::new(&self.prefix_input_state).w(px(220.)).disabled(is_running))
                    .child(
                        Label::new(SharedString::from(format!("{filtered_count}/{total_count}")))
                            .text_xs()
                            .text_color(muted),
                    ),
            )
            .when(!is_copy, |this| {
                this.child(Label::new(hint).text_xs().text_color(muted))
            })
            .children(copy_controls)
            .children(status)
            .child(action_row)
    }
}
