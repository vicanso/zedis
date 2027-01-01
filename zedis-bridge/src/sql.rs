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

//! The bridge's stores in PostgreSQL or MySQL (ADR 18): thin persistence
//! adapters implementing the bridge's store/backend seams so several bridge
//! processes can share state.

pub(crate) mod audit;
mod backup;
mod data;
mod records;
mod statements;
#[cfg(test)]
mod tests;

use crate::audit::BatchedAudit;
use crate::metrics::MetricsHistory;
use crate::page_data::PageData;
use crate::store::{Servers, Stores};
use crate::trash::TrashBin;
use sqlx::any::{AnyPoolOptions, install_default_drivers};
use sqlx::migrate::{MigrateError, Migrator};
use sqlx::{AnyPool, Row};
use statements::Stmt;
use std::io;
use std::sync::Arc;
use std::time::Duration;
use zedis_connection::string::{decrypt, encrypt};

/// The URL of the database the bridge keeps its stores in, when not the
/// local directory.
pub const STORE_ENV: &str = "ZEDIS_BRIDGE_STORE";

const POOL_SIZE: u32 = 10;
const ACQUIRE_TIMEOUT: Duration = Duration::from_secs(10);

const MASTER_KEY_CHECK: &str = "master_key_check";
pub(crate) const MASTER_KEY_CHECK_TEXT: &str = "zedis-bridge master key check";

/// One row read from `_sqlx_migrations` during preflight inspection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AppliedMigrationRow {
    pub version: i64,
    pub description: String,
    pub success: bool,
    pub checksum: Vec<u8>,
}

/// Which database the store is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialect {
    Postgres,
    MySql,
}

impl Dialect {
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Postgres => "PostgreSQL",
            Self::MySql => "MySQL",
        }
    }

    fn of(backend: &str) -> io::Result<Self> {
        match backend {
            "PostgreSQL" => Ok(Self::Postgres),
            "MySQL" => Ok(Self::MySql),
            other => Err(io::Error::other(format!(
                "the bridge keeps its stores in PostgreSQL or MySQL, not {other}"
            ))),
        }
    }

    fn sql(self, stmt: &Stmt) -> &'static str {
        match self {
            Self::Postgres => stmt.pg,
            Self::MySql => stmt.my,
        }
    }
}

async fn migrate(pool: &AnyPool, dialect: Dialect, migrator: &Migrator) -> io::Result<()> {
    let failed = |e: MigrateError| io::Error::other(format!("the store's schema could not be brought up to date: {e}"));
    let max_recoveries = migrator.iter().count();
    let mut recovered = 0usize;
    loop {
        match migrator.run(pool).await {
            Err(MigrateError::Dirty(version)) if recovered < max_recoveries => {
                recovered += 1;
                tracing::warn!(version, "a schema step was cut short; running it again");
                sqlx::query(dialect.sql(&statements::FORGET_UNFINISHED_STEP))
                    .bind(version)
                    .execute(pool)
                    .await
                    .map_err(db)?;
            }
            done => return done.map_err(failed),
        }
    }
}

/// The SQL storage adapter (`PostgreSQL` or `MySQL`).
#[derive(Clone)]
pub struct SqlStore {
    pool: AnyPool,
    dialect: Dialect,
}

impl SqlStore {
    /// Connect to `url` and detect its dialect without running migrations or
    /// writing `master_key_check`.
    pub async fn connect_without_migrate(url: &str) -> io::Result<Self> {
        install_default_drivers();
        let pool = AnyPoolOptions::new()
            .max_connections(POOL_SIZE)
            .acquire_timeout(ACQUIRE_TIMEOUT)
            .connect(url)
            .await
            .map_err(|e| io::Error::other(format!("{}: {e}", redacted(url))))?;
        let dialect = {
            let connection = pool.acquire().await.map_err(db)?;
            Dialect::of(connection.backend_name())?
        };
        Ok(Self { pool, dialect })
    }

    /// Connect to `url`, bring its schema up to this bridge's, and check
    /// the master key against it.
    pub async fn connect(url: &str) -> io::Result<Self> {
        let store = Self::connect_without_migrate(url).await?;
        store.apply_migrations().await?;
        store.ensure_master_key_sealed().await?;
        Ok(store)
    }

    pub(crate) fn migrator(dialect: Dialect) -> Migrator {
        match dialect {
            Dialect::Postgres => sqlx::migrate!("migrations/postgres"),
            Dialect::MySql => sqlx::migrate!("migrations/mysql"),
        }
    }

    pub(crate) async fn apply_migrations(&self) -> io::Result<()> {
        migrate(&self.pool, self.dialect, &Self::migrator(self.dialect)).await
    }

    pub(crate) async fn ensure_master_key_sealed(&self) -> io::Result<()> {
        self.check_master_key().await
    }

    pub(crate) async fn server_version(&self) -> io::Result<String> {
        sqlx::query(self.sql(&statements::SERVER_VERSION))
            .fetch_one(&self.pool)
            .await
            .map_err(db)?
            .try_get(0)
            .map_err(db)
    }

    pub(crate) async fn table_exists(&self, table: &str) -> io::Result<bool> {
        let count: i64 = sqlx::query(self.sql(&statements::TABLE_EXISTS))
            .bind(table.to_string())
            .fetch_one(&self.pool)
            .await
            .map_err(db)?
            .try_get(0)
            .map_err(db)?;
        Ok(count > 0)
    }

    pub(crate) async fn read_master_key_check(&self) -> io::Result<Option<String>> {
        if !self.table_exists("store_meta").await? {
            return Ok(None);
        }
        let row = sqlx::query(self.sql(&statements::META_GET))
            .bind(MASTER_KEY_CHECK)
            .fetch_optional(&self.pool)
            .await
            .map_err(db)?;
        row.map(|r| r.try_get::<String, _>(0).map_err(db)).transpose()
    }

    pub(crate) async fn list_applied_migrations(&self) -> io::Result<Option<Vec<AppliedMigrationRow>>> {
        if !self.table_exists("_sqlx_migrations").await? {
            return Ok(None);
        }
        let rows = sqlx::query(self.sql(&statements::APPLIED_MIGRATIONS))
            .fetch_all(&self.pool)
            .await
            .map_err(db)?;
        let mut applied = Vec::with_capacity(rows.len());
        for row in rows {
            applied.push(AppliedMigrationRow {
                version: row.try_get(0).map_err(db)?,
                description: row.try_get(1).map_err(db)?,
                success: row.try_get::<i64, _>(2).map_err(db)? != 0,
                checksum: row.try_get(3).map_err(db)?,
            });
        }
        Ok(Some(applied))
    }

    pub fn dialect(&self) -> Dialect {
        self.dialect
    }

    fn sql(&self, stmt: &Stmt) -> &'static str {
        self.dialect.sql(stmt)
    }

    /// Deep domain modules backed by this SQL adapter.
    pub fn stores(self) -> Stores {
        let store = Arc::new(self);
        Stores {
            accounts: store.clone(),
            logins: store.clone(),
            servers: Servers::new(store.clone()),
            trash: TrashBin::new(store.clone()),
            metrics: MetricsHistory::new(store.clone()),
            page_data: PageData::new(store.clone()),
            setup: store.clone(),
            audit: Some(Arc::new(BatchedAudit::start(store.clone()))),
            peers: Some(store),
        }
    }

    async fn check_master_key(&self) -> io::Result<()> {
        let sealed = encrypt(MASTER_KEY_CHECK_TEXT).map_err(|e| io::Error::other(e.to_string()))?;
        sqlx::query(self.sql(&statements::META_PUT_IF_NONE))
            .bind(MASTER_KEY_CHECK)
            .bind(sealed)
            .execute(&self.pool)
            .await
            .map_err(db)?;
        let stored: String = sqlx::query(self.sql(&statements::META_GET))
            .bind(MASTER_KEY_CHECK)
            .fetch_one(&self.pool)
            .await
            .map_err(db)?
            .try_get(0)
            .map_err(db)?;
        match decrypt(&stored) {
            Ok(text) if text == MASTER_KEY_CHECK_TEXT => Ok(()),
            _ => Err(io::Error::other(
                "this bridge's master.key is not the one the store's other bridges use: \
                 give every bridge on one store the same master.key",
            )),
        }
    }

    /// Whether the database holds no account, server entry or script (`import-local`).
    pub async fn is_empty(&self) -> io::Result<bool> {
        let count: i64 = sqlx::query(self.sql(&statements::AUTHORED_COUNT))
            .fetch_one(&self.pool)
            .await
            .map_err(db)?
            .try_get(0)
            .map_err(db)?;
        Ok(count == 0)
    }

    async fn bump(&self, tx: &mut sqlx::Transaction<'static, sqlx::Any>, name: &str) -> io::Result<()> {
        sqlx::query(self.sql(&statements::VERSION_BUMP))
            .bind(name)
            .execute(&mut **tx)
            .await
            .map_err(db)?;
        Ok(())
    }
}

fn db(e: sqlx::Error) -> io::Error {
    io::Error::other(e)
}

fn counter(stored: i64) -> u64 {
    u64::try_from(stored).unwrap_or(0)
}

fn stored(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

/// `url` with user, password, and query parameters stripped for safe logging.
pub fn redacted(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return "a store URL".to_string();
    };
    let rest = rest.rsplit_once('@').map_or(rest, |(_, host)| host);
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    format!("{scheme}://{rest}")
}
