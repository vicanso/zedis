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

//! SQL [`AuditBackend`] implementation (ADR 18). Batching and fail-open queue
//! policy live in [`crate::audit::BatchedAudit`].

use super::statements::{self as st};
use super::{SqlStore, db};
use crate::store::{AuditBackend, AuditEntry, AuditPage, AuditQuery, StoreFuture};
use serde_json::value::RawValue;
use sqlx::Row;
use std::io;

/// Inserts one batch of audit entries in a single SQL transaction.
pub(crate) async fn write_batch(store: &SqlStore, batch: Vec<AuditEntry>) -> io::Result<()> {
    let mut tx = store.pool.begin().await.map_err(db)?;
    for entry in batch {
        sqlx::query(store.sql(&st::AUDIT_ADD))
            .bind(entry.at_ms)
            .bind(entry.account)
            .bind(entry.event)
            .bind(entry.server)
            .bind(String::from_utf8_lossy(&entry.line).into_owned())
            .execute(&mut *tx)
            .await
            .map_err(db)?;
    }
    tx.commit().await.map_err(db)
}

impl SqlStore {
    /// Reads up to `limit` audit rows strictly in insertion order (`id > after_id`).
    pub(crate) async fn audit_page_asc(&self, after_id: i64, limit: i64) -> io::Result<Vec<(i64, String)>> {
        let rows = sqlx::query(self.sql(&st::AUDIT_VERIFY_PAGE))
            .bind(after_id)
            .bind(limit)
            .fetch_all(&self.pool)
            .await
            .map_err(db)?;
        rows.into_iter()
            .map(|row| {
                Ok((
                    row.try_get::<i64, _>(0).map_err(db)?,
                    row.try_get::<String, _>(1).map_err(db)?,
                ))
            })
            .collect()
    }
}

impl AuditBackend for SqlStore {
    fn write_batch(&self, batch: Vec<AuditEntry>) -> StoreFuture<()> {
        let store = self.clone();
        Box::pin(async move { write_batch(&store, batch).await })
    }

    fn query(&self, query: AuditQuery) -> StoreFuture<AuditPage> {
        let store = self.clone();
        Box::pin(async move {
            let limit = query.limit();
            let before: Option<i64> = query.before.as_deref().and_then(|at| at.parse().ok());
            let rows = sqlx::query(store.sql(&st::AUDIT_QUERY))
                .bind(query.since_ms)
                .bind(query.since_ms)
                .bind(query.until_ms)
                .bind(query.until_ms)
                .bind(query.account.clone())
                .bind(query.account)
                .bind(query.event.clone())
                .bind(query.event)
                .bind(query.server.clone())
                .bind(query.server)
                .bind(before)
                .bind(before)
                .bind(i64::try_from(limit).unwrap_or(i64::MAX))
                .fetch_all(&store.pool)
                .await
                .map_err(db)?;
            let mut page = AuditPage::default();
            let mut last = None;
            for row in rows {
                last = Some(row.try_get::<i64, _>(0).map_err(db)?);
                let line: String = row.try_get(1).map_err(db)?;
                page.lines.push(RawValue::from_string(line).map_err(io::Error::other)?);
            }
            if page.lines.len() == limit {
                page.next = last.map(|id| id.to_string());
            }
            Ok(page)
        })
    }

    fn prune(&self, before_ms: i64) -> StoreFuture<u64> {
        let store = self.clone();
        Box::pin(async move {
            Ok(sqlx::query(store.sql(&st::AUDIT_PRUNE))
                .bind(before_ms)
                .execute(&store.pool)
                .await
                .map_err(db)?
                .rows_affected())
        })
    }
}
