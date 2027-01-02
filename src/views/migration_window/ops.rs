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

use super::*;
use crate::connection::{
    ChannelSubscription, DangerKind, ServerDb, SubscribeKind, config_set, get_keyspace_events_config, get_server,
    preview_key_conflicts, verify_copied_keys,
};
use crate::states::transfer::apply_follow_event;
use crate::states::{KeySource, MigrationCheckpoint, MigrationCheckpointJob, delete_migration_checkpoint};
use crate::views::{confirm_dangerous_command, open_compare_for_key};

impl ZedisMigrationWindow {
    /// Resume a persisted checkpoint from `unfinished_jobs`.
    pub(super) fn resume_checkpoint(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(cp) = self.unfinished_jobs.get(index).cloned() else {
            return;
        };
        self.stop_follow(cx);
        self.drop_preview();
        // The form has to match the job before it runs, and before Copy
        // again: otherwise a resumed pattern copy still shows `*` and
        // Unlimited, and the next click copies the whole keyspace.
        self.apply_checkpoint_fields(&cp, window, cx);
        match &cp.job {
            MigrationCheckpointJob::Copy {
                target_id, target_db, ..
            } => {
                let state = self.state.clone();
                let summary = cp.summary.clone();
                let target_id = target_id.clone();
                let target_db = *target_db;
                confirm_target_write_if_needed(
                    target_id.as_str(),
                    target_db,
                    Some(&summary),
                    window,
                    cx,
                    move |_token, _window, cx| {
                        let job = cp.clone().into_migration_job();
                        state.update(cx, |s, cx| s.start(job, cx));
                    },
                );
            }
            MigrationCheckpointJob::Export { .. } => {
                let job = cp.into_migration_job();
                self.state.update(cx, |s, cx| s.start(job, cx));
            }
        }
    }

    /// Put the checkpoint's destination, patterns, types and rate limit back
    /// on the form. Does not start the job.
    fn apply_checkpoint_fields(&mut self, cp: &MigrationCheckpoint, window: &mut Window, cx: &mut Context<Self>) {
        match &cp.job {
            MigrationCheckpointJob::Copy {
                target_id,
                target_db,
                source,
                conflict,
                throttle,
                ..
            } => {
                self.destination = Destination::Server;
                window.set_window_title(&self.title_label(cx));
                self.target_server_id = Some(SharedString::from(target_id.clone()));
                let selected = find_copy_target_index(&self.targets, self.target_server_id.as_ref());
                self.target_select
                    .update(cx, |select, cx| select.set_selected_index(selected, window, cx));
                self.conflict_mode = *conflict;
                self.throttle = *throttle;
                self.target_db_input
                    .update(cx, |input, cx| input.set_value(target_db.to_string(), window, cx));
                self.apply_key_source(source, window, cx);
            }
            MigrationCheckpointJob::Export {
                output_path,
                format,
                source,
                throttle,
                ..
            } => {
                self.destination = Destination::File;
                window.set_window_title(&self.title_label(cx));
                self.chosen_path = Some(output_path.clone());
                self.export_format = *format;
                self.throttle = *throttle;
                self.apply_key_source(source, window, cx);
            }
        }
        cx.notify();
    }

    fn apply_key_source(&mut self, source: &KeySource, window: &mut Window, cx: &mut Context<Self>) {
        match source {
            KeySource::Patterns { patterns, types } => {
                self.source_mode = KeySourceMode::ScanPatterns;
                self.selected_types = types.iter().cloned().map(SharedString::from).collect();
                self.last_copy_patterns = Some(patterns.iter().cloned().map(SharedString::from).collect());
                let text = patterns.join(", ");
                self.patterns_input_state
                    .update(cx, |input, cx| input.set_value(text, window, cx));
            }
            KeySource::Keys { .. } => {
                self.source_mode = KeySourceMode::LoadedKeys;
                self.last_copy_patterns = None;
            }
        }
    }

    /// Discard an unfinished job checkpoint from `JobManager`.
    pub(super) fn discard_checkpoint(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(cp) = self.unfinished_jobs.get(index) else {
            return;
        };
        let id = cp.id.clone();
        delete_migration_checkpoint(&id);
        self.unfinished_jobs.retain(|j| j.id != id);
        cx.notify();
    }

    /// Starts best-effort live sync follow mode for a completed pattern copy.
    pub(super) fn start_follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let MigrationWindowMode::Export { server_id, db, .. } = &self.mode else {
            return;
        };
        let Some(target_id) = self.target_server_id.clone() else {
            return;
        };
        let Some(patterns) = self.last_copy_patterns.clone() else {
            return;
        };
        let source_id = server_id.clone();
        let source_db = *db;
        let target_db = self.target_db(cx);
        let source_at = ServerDb::new(source_id.as_str(), source_db);

        self.follow_needs_enable = false;
        self.follow_disconnected = false;
        cx.notify();

        let _ = window;
        cx.spawn(async move |this, cx| {
            let flags = cx
                .background_spawn({
                    let source_at = source_at.clone();
                    async move { get_keyspace_events_config(&source_at).await.unwrap_or_default() }
                })
                .await;
            if !flags.contains('K') {
                let _ = this.update(cx, |view, cx| {
                    view.follow_needs_enable = true;
                    cx.notify();
                });
                return;
            }
            let _ = this.update(cx, |view, cx| {
                view.spawn_follow_stream(source_id, source_db, target_id, target_db, patterns, cx);
            });
        })
        .detach();
    }

    /// Prompts to enable `CONFIG SET notify-keyspace-events KEA` on the source
    /// server (guarded by `confirm_dangerous_command`), then starts following.
    pub(super) fn enable_keyspace_on_source_and_follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let MigrationWindowMode::Export { server_id, db, .. } = &self.mode else {
            return;
        };
        let Ok(source_server) = get_server(server_id.as_str()) else {
            return;
        };
        if source_server.readonly.unwrap_or(false) {
            return;
        }
        let source_id = server_id.clone();
        let source_db = *db;
        let Some(target_id) = self.target_server_id.clone() else {
            return;
        };
        let target_db = self.target_db(cx);
        let Some(patterns) = self.last_copy_patterns.clone() else {
            return;
        };
        let weak = cx.entity().downgrade();
        confirm_dangerous_command(
            &source_server,
            source_db,
            &DangerKind::ConfigSet,
            Some("CONFIG SET notify-keyspace-events KEA"),
            window,
            cx,
            move |_window, cx| {
                let Some(entity) = weak.upgrade() else {
                    return;
                };
                let source_id = source_id.clone();
                let target_id = target_id.clone();
                let patterns = patterns.clone();
                entity.update(cx, |view, cx| {
                    view.follow_needs_enable = false;
                    cx.spawn(async move |this, cx| {
                        let at = ServerDb::new(source_id.as_str(), source_db);
                        let res = cx
                            .background_spawn(async move { config_set(&at, "notify-keyspace-events", "KEA").await })
                            .await;
                        if res.is_ok() {
                            let _ = this.update(cx, |view, cx| {
                                view.spawn_follow_stream(source_id, source_db, target_id, target_db, patterns, cx);
                            });
                        }
                    })
                    .detach();
                });
            },
        );
    }

    pub(super) fn spawn_follow_stream(
        &mut self,
        source_id: SharedString,
        source_db: usize,
        target_id: SharedString,
        target_db: usize,
        patterns: Vec<SharedString>,
        cx: &mut Context<Self>,
    ) {
        self.following = true;
        self.follow_synced_count = 0;
        self.follow_last_key = None;
        self.follow_disconnected = false;
        cx.notify();

        let source_at = ServerDb::new(source_id.as_str(), source_db);
        let target_at = ServerDb::new(target_id.as_str(), target_db);
        let psub_patterns: Vec<String> = patterns
            .iter()
            .map(|p| format!("__keyspace@{source_db}__:{p}"))
            .collect();
        let prefix_to_strip = format!("__keyspace@{source_db}__:");

        self.follow_task = Some(cx.spawn(async move |this, cx| {
            let sub = cx
                .background_spawn({
                    let source_at = source_at.clone();
                    let psub_patterns = psub_patterns.clone();
                    async move {
                        let refs: Vec<&str> = psub_patterns.iter().map(String::as_str).collect();
                        ChannelSubscription::open(&source_at, SubscribeKind::KeyspaceEvents, &refs).await
                    }
                })
                .await;
            let Ok(mut pubsub) = sub else {
                let _ = this.update(cx, |view, cx| {
                    view.following = false;
                    view.follow_disconnected = true;
                    cx.notify();
                });
                return;
            };

            loop {
                let (next_msg, returned_pubsub) = cx
                    .background_spawn(async move {
                        let msg = pubsub.next_message().await;
                        (msg, pubsub)
                    })
                    .await;
                pubsub = returned_pubsub;
                let Some(msg) = next_msg else {
                    let _ = this.update(cx, |view, cx| {
                        view.following = false;
                        view.follow_disconnected = true;
                        cx.notify();
                    });
                    break;
                };
                let Some(key) = msg.channel.strip_prefix(&prefix_to_strip).map(str::to_string) else {
                    continue;
                };
                let event = String::from_utf8_lossy(&msg.payload).trim().to_string();
                let source_at_op = source_at.clone();
                let target_at_op = target_at.clone();
                let key_op = key.clone();
                let event_op = event.clone();
                let _ = cx
                    .background_spawn(async move {
                        apply_follow_event(&source_at_op, &target_at_op, key_op, &event_op).await
                    })
                    .await;
                let alive = this.update(cx, |view, cx| {
                    view.follow_synced_count += 1;
                    view.follow_last_key = Some(format!("{key} ({event})").into());
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        }));
    }

    pub(super) fn stop_follow(&mut self, cx: &mut Context<Self>) {
        self.follow_task = None;
        if self.following {
            self.following = false;
            cx.notify();
        }
    }

    /// Opens the Compare window pre-populated with `key` so the user can
    /// inspect a verification mismatch in one click.
    pub(super) fn open_key_in_compare(&self, key: SharedString, cx: &mut App) {
        let MigrationWindowMode::Export {
            server_id,
            server_name,
            db,
            ..
        } = &self.mode
        else {
            return;
        };
        let Some(target_id) = self.target_server_id.clone() else {
            return;
        };
        open_compare_for_key(
            server_id.clone(),
            server_name.clone(),
            *db,
            target_id,
            self.target_db(cx),
            key,
            cx,
        );
    }

    /// Post-copy verification: checks that each copied key exists on the
    /// target with the same type and value.
    pub(super) fn verify_copy(&mut self, cx: &mut Context<Self>) {
        let MigrationWindowMode::Export { server_id, db, .. } = &self.mode else {
            return;
        };
        let Some(target_id) = self.target_server_id.clone() else {
            return;
        };
        if self.verify_running || self.target_is_source(cx) {
            return;
        }
        let keys: Vec<String> = match self.source_mode {
            KeySourceMode::LoadedKeys => self
                .filtered_export_keys(cx)
                .iter()
                .map(|key| key.to_string())
                .collect(),
            KeySourceMode::ScanPatterns => self
                .state
                .read(cx)
                .copied_keys()
                .iter()
                .map(|key| key.to_string())
                .collect(),
        };
        if keys.is_empty() {
            return;
        }
        let source_at = ServerDb::new(server_id.as_str(), *db);
        let target_at = ServerDb::new(target_id.as_str(), self.target_db(cx));
        self.verify_cancel = Arc::new(AtomicBool::new(false));
        let cancel = self.verify_cancel.clone();
        let superseded = self.verify_cancel.clone();
        self.verify_running = true;
        self.verify_error = None;
        self.verify_report = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { verify_copied_keys(&source_at, &target_at, &keys, &cancel).await })
                .await;
            let _ = this.update(cx, |view, cx| {
                if superseded.load(Ordering::Acquire) {
                    return;
                }
                view.verify_running = false;
                match result {
                    Ok(report) => {
                        view.verify_report = Some(report);
                        view.verify_error = None;
                    }
                    Err(e) => {
                        error!(error = %e, "copy verification failed");
                        view.verify_report = None;
                        view.verify_error = Some(e.to_string().into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Dry run of a copy: `EXISTS` for the active key source on the target
    /// (loaded filtered keys or a bounded `SCAN` sample when using patterns).
    pub(super) fn preview_copy(&mut self, cx: &mut Context<Self>) {
        let MigrationWindowMode::Export { server_id, db, .. } = &self.mode else {
            return;
        };
        let Some(target_id) = self.target_server_id.clone() else {
            return;
        };
        if self.preview_running || self.target_is_source(cx) {
            return;
        }
        let target_at = ServerDb::new(target_id.as_str(), self.target_db(cx));
        let source_at = ServerDb::new(server_id.as_str(), *db);
        let source = self.active_key_source(cx);
        match &source {
            KeySource::Keys { keys } if keys.is_empty() => return,
            KeySource::Patterns { patterns, .. } if patterns.is_empty() => return,
            _ => {}
        }
        self.preview_cancel = Arc::new(AtomicBool::new(false));
        let cancel = self.preview_cancel.clone();
        let superseded = self.preview_cancel.clone();
        self.preview_running = true;
        self.preview_error = None;
        self.preview = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    match source {
                        KeySource::Keys { keys } => {
                            preview_key_conflicts(
                                target_at.server_id(),
                                target_at.db(),
                                &keys,
                                PREVIEW_SAMPLE_LIMIT,
                                &cancel,
                            )
                            .await
                        }
                        KeySource::Patterns { patterns, types } => {
                            preview_pattern_conflicts(
                                &source_at,
                                &target_at,
                                &patterns,
                                &types,
                                PATTERN_PREVIEW_MAX_KEYS,
                                PREVIEW_SAMPLE_LIMIT,
                                &cancel,
                            )
                            .await
                        }
                    }
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                if superseded.load(Ordering::Acquire) {
                    return;
                }
                view.preview_running = false;
                match result {
                    Ok(preview) => {
                        view.preview = Some(preview);
                        view.preview_error = None;
                    }
                    Err(e) => {
                        error!(error = %e, "copy conflict preview failed");
                        view.preview = None;
                        view.preview_error = Some(e.to_string().into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}
