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

//! Fail-open bounded audit writer shared by all remote [`AuditBackend`] stores
//! (SQL and Redis).

use crate::audit::chain::ChainState;
use crate::store::{AuditBackend, AuditEntry, AuditLog, AuditPage, AuditQuery, StoreFuture};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

const DEFAULT_QUEUE_CAPACITY: usize = 10_000;
const DEFAULT_BATCH_SIZE: usize = 200;
const DROP_REPORT_EVERY: Duration = Duration::from_secs(60);

/// Asynchronous batched [`AuditLog`] sitting above any [`AuditBackend`].
///
/// Appends are non-blocking (`try_send`): a full queue drops entries, increments
/// the dropped counter, and rate-limits error reports to [`DROP_REPORT_EVERY`].
pub(crate) struct BatchedAudit {
    backend: Arc<dyn AuditBackend>,
    tx: mpsc::Sender<AuditEntry>,
    dropped: Arc<AtomicU64>,
    last_drop_report: Mutex<Option<Instant>>,
}

impl BatchedAudit {
    /// Starts the background batch writer with default queue and batch sizes.
    pub(crate) fn start(backend: Arc<dyn AuditBackend>) -> Self {
        Self::with_capacity(backend, DEFAULT_QUEUE_CAPACITY, DEFAULT_BATCH_SIZE)
    }

    pub(crate) fn with_capacity(backend: Arc<dyn AuditBackend>, queue_capacity: usize, batch_size: usize) -> Self {
        let (tx, rx) = mpsc::channel(queue_capacity.max(1));
        let dropped: Arc<AtomicU64> = Arc::default();
        tokio::spawn(write_loop(backend.clone(), rx, batch_size.max(1), dropped.clone()));
        Self {
            backend,
            tx,
            dropped,
            last_drop_report: Mutex::default(),
        }
    }

    /// Number of entries dropped since start due to a full queue or failed writes.
    pub(crate) fn dropped_count(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

async fn seed_chain(backend: &Arc<dyn AuditBackend>) -> ChainState {
    match backend
        .query(AuditQuery {
            limit: Some(1),
            ..AuditQuery::default()
        })
        .await
    {
        Ok(page) => ChainState::from_latest_page(&page),
        Err(e) => {
            tracing::warn!(error = %e, "could not seed audit hash chain from store; starting from genesis");
            ChainState::genesis()
        }
    }
}

async fn write_loop(
    backend: Arc<dyn AuditBackend>,
    mut rx: mpsc::Receiver<AuditEntry>,
    batch_size: usize,
    dropped: Arc<AtomicU64>,
) {
    let mut chain = seed_chain(&backend).await;
    let mut batch = Vec::with_capacity(batch_size);
    while rx.recv_many(&mut batch, batch_size).await > 0 {
        let mut to_send = std::mem::take(&mut batch);
        for entry in &mut to_send {
            chain.stamp_entry(entry);
        }
        let count = to_send.len();
        if let Err(e) = backend.write_batch(to_send).await {
            dropped.fetch_add(count as u64, Ordering::Relaxed);
            tracing::error!(error = %e, lost = count, "audit lines lost: the store did not take them");
        }
    }
}

impl AuditLog for BatchedAudit {
    fn append(&self, entry: AuditEntry) {
        if self.tx.try_send(entry).is_ok() {
            return;
        }
        let dropped = self.dropped.fetch_add(1, Ordering::Relaxed) + 1;
        let mut last = self
            .last_drop_report
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if last.is_none_or(|at| at.elapsed() >= DROP_REPORT_EVERY) {
            *last = Some(Instant::now());
            tracing::error!(dropped, "audit lines lost: the store is behind and its queue is full");
        }
    }

    fn query(&self, query: AuditQuery) -> StoreFuture<AuditPage> {
        self.backend.query(query)
    }

    fn prune(&self, before_ms: i64) -> StoreFuture<u64> {
        self.backend.prune(before_ms)
    }

    fn dropped_count(&self) -> u64 {
        Self::dropped_count(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;
    use tokio::sync::Notify;

    struct BlockingAuditBackend {
        gate: Arc<Notify>,
        written: Mutex<Vec<AuditEntry>>,
    }

    impl BlockingAuditBackend {
        fn new(gate: Arc<Notify>) -> Self {
            Self {
                gate,
                written: Mutex::default(),
            }
        }
    }

    impl AuditBackend for BlockingAuditBackend {
        fn write_batch(&self, batch: Vec<AuditEntry>) -> StoreFuture<()> {
            let gate = self.gate.clone();
            let written_count = batch.len();
            self.written.lock().unwrap_or_else(|p| p.into_inner()).extend(batch);
            Box::pin(async move {
                if written_count > 0 {
                    gate.notified().await;
                }
                Ok(())
            })
        }

        fn query(&self, _query: AuditQuery) -> StoreFuture<AuditPage> {
            Box::pin(async { Ok(AuditPage::default()) })
        }

        fn prune(&self, _before_ms: i64) -> StoreFuture<u64> {
            Box::pin(async { Err(io::Error::other("unused")) })
        }
    }

    #[tokio::test]
    async fn full_queue_drops_entries_without_blocking_and_tracks_count() {
        let gate = Arc::new(Notify::new());
        let backend = Arc::new(BlockingAuditBackend::new(gate.clone()));
        let audit = BatchedAudit::with_capacity(backend.clone(), 2, 1);

        let entry = |n: i64| AuditEntry {
            at_ms: n,
            account: "alice".to_string(),
            event: "login".to_string(),
            server: None,
            line: format!(r#"{{"n":{n}}}"#).into_bytes(),
        };

        // First entry enters the background writer and pauses at `gate`.
        audit.append(entry(1));
        tokio::task::yield_now().await;

        // Fill capacity (2), then overflow by 3 more without blocking.
        for n in 2..=6 {
            audit.append(entry(n));
        }
        assert!(audit.dropped_count() >= 2, "overflow entries must be counted");

        gate.notify_waiters();
        tokio::task::yield_now().await;
    }
}
