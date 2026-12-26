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

//! Portable GPUI glue for headless background tasks: [`ExecutorTimer`] backs
//! [`TransferTimer`] on GPUI's background executor, and [`PacedNotifier`]
//! frame-paces foreground repaints with leading-immediate + trailing flush.

use crate::helpers::pacing;
use crate::states::transfer::TransferTimer;
use futures::future::BoxFuture;
use gpui::{BackgroundExecutor, Context, Task};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use web_time::Instant;

/// [`TransferTimer`] adapter backed by GPUI's [`BackgroundExecutor`].
#[derive(Clone)]
pub(crate) struct ExecutorTimer(pub(crate) BackgroundExecutor);

impl TransferTimer for ExecutorTimer {
    fn sleep(&self, duration: Duration) -> BoxFuture<'_, ()> {
        Box::pin(self.0.timer(duration))
    }
}

/// Decision returned by [`PacedNotifier::tick`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PaceDecision {
    /// Outside the pace window (first update or interval elapsed): notify immediately.
    NotifyNow,
    /// Within the pace window: trailing timer armed (or already pending).
    Defer,
}

/// Leading-immediate, trailing-timer repaint pacer bounded by
/// [`pacing::BATCH_PROGRESS_PACE`].
#[derive(Default)]
pub(crate) struct PacedNotifier {
    last_notified_at: Option<Instant>,
    pending: Arc<AtomicBool>,
    pending_timer: Option<Task<()>>,
}

impl PacedNotifier {
    /// Clears any armed trailing timer and forgets prior timing state so the
    /// next run starts with an immediate leading notification.
    pub(crate) fn reset(&mut self) {
        self.pending_timer = None;
        self.pending.store(false, Ordering::Release);
        self.last_notified_at = None;
    }

    /// Cancels any armed trailing timer and stamps the last-notified instant
    /// when a terminal or trailing flush has just updated the UI.
    pub(crate) fn flush_now(&mut self) {
        self.pending_timer = None;
        self.pending.store(false, Ordering::Release);
        self.last_notified_at = Some(Instant::now());
    }

    /// Records an incoming update and either clears the caller to notify
    /// immediately or arms one trailing timer that calls `on_trailing`.
    pub(crate) fn tick<T: 'static>(
        &mut self,
        cx: &mut Context<T>,
        on_trailing: fn(&mut T, &mut Context<T>),
    ) -> PaceDecision {
        let now = Instant::now();
        let due_in = self
            .last_notified_at
            .and_then(|last| pacing::BATCH_PROGRESS_PACE.checked_sub(now.saturating_duration_since(last)))
            .filter(|d| !d.is_zero());
        let Some(wait) = due_in else {
            self.pending_timer = None;
            self.pending.store(false, Ordering::Release);
            self.last_notified_at = Some(now);
            return PaceDecision::NotifyNow;
        };
        if !self.pending.swap(true, Ordering::AcqRel) {
            let pending = self.pending.clone();
            self.pending_timer = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                pending.store(false, Ordering::Release);
                let _ = this.update(cx, |this, cx| {
                    on_trailing(this, cx);
                });
            }));
        }
        PaceDecision::Defer
    }
}
