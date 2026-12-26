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

//! Background task spawning, stale-result guarding, and error recording for
//! [`ZedisServerState`].

use super::event::{ServerEvent, ServerTask};
use super::types::{ErrorMessage, MAX_ERROR_MESSAGES, RedisServerStatus};
use super::{Result, ZedisServerState, user_error};
use crate::error::Error;
use crate::states::i18n_common;
use gpui::SharedString;
use gpui::prelude::*;
use tracing::{debug, error, info};
use web_time::Instant;

/// What a background task was launched against, for the stale-result guard
/// and its log lines: everything about a task that does not depend on its
/// types.
///
/// `spawn_with_arg` is compiled once per call site, because each passes its
/// own closures. `begin_task`, `settle_task` and `log_completed` take this
/// instead and are `#[inline(never)]`, so the offline check, the error
/// reporting and the log lines exist once rather than in every instance —
/// about 200 KiB of the release binary's code.
pub(super) struct TaskRun {
    name: ServerTask,
    arg: SharedString,
    server_id: SharedString,
    db: usize,
    start: Instant,
}

impl TaskRun {
    #[inline(never)]
    fn log_completed(&self) {
        if !matches!(
            self.name,
            ServerTask::RefreshRedisInfo | ServerTask::RefreshDbsize | ServerTask::RefreshValueHeader
        ) {
            info!(
                task = self.name.as_str(),
                arg = self.arg.as_str(),
                server_id = self.server_id.as_str(),
                latency_ms = self.start.elapsed().as_millis(),
                "Task completed"
            );
        }
    }
}

impl ZedisServerState {
    /// Add an error message to the history and emit error event.
    ///
    /// Maintains a rolling window of `MAX_ERROR_MESSAGES` most recent errors,
    /// surfacing user-friendly guidance in `message` and keeping raw technical
    /// detail (if any) in `detail`.
    pub(super) fn add_error_message(
        &mut self,
        category: String,
        message: String,
        detail: String,
        cx: &mut Context<Self>,
    ) {
        let mut guard = self.error_messages.write();

        // Remove oldest error if at capacity
        if guard.len() >= MAX_ERROR_MESSAGES {
            guard.remove(0);
        }

        let info = ErrorMessage {
            category: category.into(),
            message: message.into(),
            detail: detail.into(),
        };
        guard.push(info.clone());
        self.emit_error_notification(info.message.clone(), cx);
        cx.emit(ServerEvent::ErrorOccurred(info));
    }

    fn add_task_error(&mut self, category: String, err: &Error, cx: &mut Context<Self>) {
        let (summary, detail) = user_error::format_user_error(err, cx);
        self.add_error_message(category, summary.to_string(), detail.to_string(), cx);
    }

    /// Spawn an async background task with error handling
    ///
    /// This is the core async task dispatcher that:
    /// 1. Emits a Spawn event for UI feedback
    /// 2. Runs the task in a background thread pool
    /// 3. Captures errors and adds them to error history
    /// 4. Calls the callback with the result
    ///
    /// # Type Parameters
    /// * `T` - The success return type of the task
    /// * `Fut` - The future type returned by the task closure
    ///
    /// # Arguments
    /// * `name` - Task identifier for logging and error tracking
    /// * `task` - Async closure that performs the operation
    /// * `callback` - Called with the result when task completes
    /// * `cx` - Context for spawning and state updates
    pub(super) fn spawn<T, Fut>(
        &mut self,
        name: ServerTask,
        task: impl FnOnce() -> Fut + Send + 'static,
        callback: impl FnOnce(&mut Self, Result<T>, &mut Context<Self>) + Send + 'static,
        cx: &mut Context<Self>,
    ) where
        T: Send + 'static,
        Fut: Future<Output = Result<T>> + Send + 'static,
    {
        self.spawn_with_arg(name, SharedString::default(), task, callback, cx);
    }

    /// Whether the user took this server offline, in which case nothing may
    /// reach it: says why (throttled, so a background refresh loop can't
    /// spam a notice every tick) and answers `true`. A write checks this
    /// *before* its optimistic change — [`Self::spawn`] drops the task, and
    /// the change it had already made was never taken back.
    pub(crate) fn refuse_while_offline(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.link.manually_offline {
            return false;
        }
        if self.link.offline_notice_due() {
            self.emit_warning_notification(i18n_common(cx, "reconnect_first"), cx);
        }
        true
    }

    /// Like [`Self::spawn`] but records `arg` — the command's main argument
    /// (key name, scan pattern, channel, …) — on the task's
    /// completion/failure log lines so background tasks running against the
    /// same server can be told apart in the logs.
    pub(super) fn spawn_with_arg<T, Fut>(
        &mut self,
        name: ServerTask,
        arg: impl Into<SharedString>,
        task: impl FnOnce() -> Fut + Send + 'static,
        callback: impl FnOnce(&mut Self, Result<T>, &mut Context<Self>) + Send + 'static,
        cx: &mut Context<Self>,
    ) where
        T: Send + 'static,
        Fut: Future<Output = Result<T>> + Send + 'static,
    {
        let Some(run) = self.begin_task(name, arg.into(), cx) else {
            return;
        };
        cx.spawn(async move |handle, cx| {
            // Run task in background executor (thread pool)
            let task = cx.background_spawn(async move { task().await });
            let result: Result<T> = task.await;

            // Update state with result on main thread
            handle.update(cx, move |this, cx| {
                if !this.settle_task(&run, result.as_ref().err(), cx) {
                    return;
                }
                callback(this, result, cx);
                run.log_completed();
            })
        })
        .detach();
    }

    /// What [`Self::spawn_with_arg`] does before the task runs, or `None`
    /// when it must not run. Out of line — see [`TaskRun`].
    #[inline(never)]
    pub(super) fn begin_task(
        &mut self,
        name: ServerTask,
        arg: SharedString,
        cx: &mut Context<Self>,
    ) -> Option<TaskRun> {
        // Manually disconnected: run no Redis query. Every op here calls
        // get_client, which silently re-establishes the link the user just
        // dropped (hence "offline but data still loads"). reconnect clears the
        // flag first (via reset), so the reload after reconnect still runs.
        if self.refuse_while_offline(cx) {
            // If `select` already flipped us to Loading before calling spawn,
            // leave Failed so the UI is not stuck on the busy skeleton with
            // no in-flight task to clear it.
            if matches!(self.link.server_status, RedisServerStatus::Loading) {
                self.link.server_status = RedisServerStatus::Failed;
                self.scan.abort_root_scan();
                cx.emit(ServerEvent::ServerInfoUpdated);
                cx.notify();
            }
            return None;
        }
        cx.emit(ServerEvent::TaskStarted(name.clone()));
        debug!(name = name.as_str(), arg = arg.as_str(), "Spawning background task");
        Some(TaskRun {
            name,
            arg,
            server_id: self.server_id.clone(),
            db: self.db,
            start: Instant::now(),
        })
    }

    /// Whether the task's callback should run: reports a failure and answers
    /// `false` for a result that belongs to a target the user has left. Out
    /// of line — see [`TaskRun`].
    #[inline(never)]
    pub(super) fn settle_task(&mut self, run: &TaskRun, failure: Option<&Error>, cx: &mut Context<Self>) -> bool {
        // Stale-result guard: the user may have switched server/db
        // while this task was in flight. Every task here is scoped to
        // the server+db that was current at launch, so applying its
        // result now would inject the previous target's data into the
        // freshly-reset state. The connection-level work already
        // happened — we only skip the state-mutating callback.
        let stale = self.server_id != run.server_id || self.db != run.db;
        if let Some(e) = failure {
            error!(
                task = run.name.as_str(),
                arg = run.arg.as_str(),
                server_id = run.server_id.as_str(),
                error = %e,
                "Task failed"
            );
            // Surface a toast only for the still-active target, and
            // never for background info refreshes or the feature
            // probe itself. A `NOPERM` / `unknown command` reply goes
            // to the feature matrix first: the first one becomes a
            // "not available on this server" notice and degrades the
            // UI; repeats stay quiet.
            if !stale
                && !run.name.is_background_refresh()
                && run.name != ServerTask::ProbeFeatures
                && !self.note_command_error(e, cx)
                && !self.note_link_error(e, cx)
            {
                self.add_task_error(run.name.as_str().to_string(), e, cx);
            }
        }
        if stale {
            return false;
        }
        if failure.is_none() && run.name != ServerTask::RefreshRedisInfo {
            self.link.reached();
        }
        true
    }

    /// After a write to the loaded value failed: the optimistic change never
    /// reached the server, so read back what the server holds rather than
    /// keep showing a write that did not happen — or guess at undoing it,
    /// which for an `RPUSH` onto a partly loaded list popped a real element.
    pub(super) fn reload_after_failed_write(&mut self, cx: &mut Context<Self>) {
        if let Some(key) = self.open.key.clone().filter(|key| !key.is_empty()) {
            self.reload_value(key, cx);
        }
    }
}
