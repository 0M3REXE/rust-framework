//! Migrations: SQL files that evolve the schema, run in order and recorded in a `migrations` table.
//!
//! A migration is a Rust file with a `migrate` function. Migrations only run forward, so to undo a
//! change, add a new migration. [`migrations!`](crate::db::migrations!) compiles a directory of them
//! into the binary:
//!
//! ```ignore
//! // database/migrations/2026_10_27_143000_create_posts_table.rs
//! use laravel::db::AnyTransaction;
//!
//! pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
//!     tx.query("CREATE TABLE posts (id BIGSERIAL PRIMARY KEY, title TEXT NOT NULL)").statement().await?;
//!     Ok(())
//! }
//! ```

mod commands;
mod database;
#[cfg(any(feature = "database-postgres", feature = "database-mysql"))]
mod missing_database;

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::pin::Pin;

use super::{AnyConnection, AnyTransaction, Driver};
use crate::Result;

pub(crate) use commands::register as register_commands;

/// The migrations an application runs, in name order.
///
/// Build a set with [`migrations!`](crate::db::migrations!), then register it with
/// [`ApplicationBuilder::with_migrations`](crate::foundation::ApplicationBuilder::with_migrations),
/// or from a package with [`Registrar::migrations`](crate::container::Registrar::migrations).
#[derive(Clone, Debug, Default)]
pub struct Migrations {
    migrations: Vec<Migration>,
}

impl Migrations {
    /// Add another set, such as a package's.
    ///
    /// ```
    /// use laravel::db::Migrations;
    ///
    /// let mut migrations = Migrations::default();
    /// migrations.add(Migrations::default());
    /// ```
    pub fn add(&mut self, migrations: Self) -> &mut Self {
        self.migrations.extend(migrations.migrations);
        self
    }

    #[doc(hidden)]
    #[must_use]
    pub fn __new(migrations: Vec<Migration>) -> Self {
        Self { migrations }
    }

    pub(crate) fn validate(&self) -> Result<(), String> {
        let mut names = BTreeSet::new();
        let duplicates: BTreeSet<_> = self
            .migrations
            .iter()
            .filter(|migration| !names.insert(migration.name))
            .map(|migration| format!("`{}`", migration.name))
            .collect();
        if duplicates.is_empty() {
            Ok(())
        } else {
            let duplicates: Vec<_> = duplicates.into_iter().collect();
            Err(format!(
                "migrations are registered more than once: {}",
                duplicates.join(", ")
            ))
        }
    }

    fn by_name(&self) -> BTreeMap<&'static str, &Migration> {
        self.migrations
            .iter()
            .map(|migration| (migration.name, migration))
            .collect()
    }
}

/// One migration, created by [`migrations!`](crate::db::migrations!).
#[doc(hidden)]
#[derive(Clone, Copy, Debug)]
pub struct Migration {
    name: &'static str,
    step: Step,
}

impl Migration {
    #[doc(hidden)]
    #[must_use]
    pub const fn __new(name: &'static str, step: Step) -> Self {
        Self { name, step }
    }
}

#[doc(hidden)]
pub type StepFuture<'a> = Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>>;

/// How `migrate` runs, chosen by its parameter.
#[doc(hidden)]
#[derive(Clone, Copy, Debug)]
pub enum Step {
    /// `&mut AnyTransaction<'_>`: in a transaction, together with the `migrations` row.
    Transaction(for<'a, 'b> fn(&'a mut AnyTransaction<'b>) -> StepFuture<'a>),
    /// `&AnyConnection`: without a transaction. The row is written once the step succeeds.
    Connection(for<'a> fn(&'a AnyConnection) -> StepFuture<'a>),
}

/// A row of the `migrations` table.
struct Ran {
    name: String,
    batch: i64,
}

/// Runs migrations on one connection and records them in its `migrations` table.
struct Migrator<'m> {
    connection: AnyConnection,
    migrations: &'m Migrations,
}

impl<'m> Migrator<'m> {
    const fn new(connection: AnyConnection, migrations: &'m Migrations) -> Self {
        Self { connection, migrations }
    }

    /// Create the `migrations` table unless it exists. PostgreSQL logs a notice for `IF NOT EXISTS` on
    /// an existing table, so check first.
    async fn create_table(&self) -> Result<()> {
        if self.table_exists().await? {
            return Ok(());
        }

        let sql = match self.connection.driver() {
            Driver::Postgres => {
                "CREATE TABLE migrations \
                 (id SERIAL PRIMARY KEY, migration VARCHAR(255) NOT NULL UNIQUE, batch INTEGER NOT NULL)"
            }
            Driver::MySql => {
                "CREATE TABLE migrations (id INT UNSIGNED AUTO_INCREMENT PRIMARY KEY, \
                 migration VARCHAR(255) NOT NULL UNIQUE, batch INT NOT NULL)"
            }
            Driver::Sqlite => {
                "CREATE TABLE migrations (id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL, \
                 migration VARCHAR NOT NULL UNIQUE, batch INTEGER NOT NULL)"
            }
        };
        self.connection.query(sql).statement().await?;
        Ok(())
    }

    async fn table_exists(&self) -> Result<bool> {
        let sql = match self.connection.driver() {
            Driver::Postgres => {
                "SELECT COUNT(*) FROM information_schema.tables \
                 WHERE table_schema = current_schema() AND table_name = 'migrations'"
            }
            Driver::MySql => {
                "SELECT COUNT(*) FROM information_schema.tables \
                 WHERE table_schema = DATABASE() AND table_name = 'migrations'"
            }
            Driver::Sqlite => "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'migrations'",
        };
        let count = self
            .connection
            .query(sql)
            .use_write_connection()
            .scalar::<i64>()
            .await?;
        Ok(count.unwrap_or(0) > 0)
    }

    /// The recorded migrations, oldest first. Without a `migrations` table, nothing has run.
    async fn ran(&self) -> Result<Vec<Ran>> {
        if !self.table_exists().await? {
            return Ok(Vec::new());
        }

        let rows = self
            .connection
            .query("SELECT migration, batch FROM migrations ORDER BY batch, migration")
            .use_write_connection()
            .select()
            .await?;
        rows.iter()
            .map(|row| {
                Ok(Ran {
                    name: row.try_get("migration")?,
                    batch: row.try_get("batch")?,
                })
            })
            .collect()
    }

    /// The registered migrations that haven't run, in name order.
    fn pending(&self, ran: &[Ran]) -> Vec<&'m Migration> {
        let ran: BTreeSet<_> = ran.iter().map(|ran| ran.name.as_str()).collect();
        self.migrations
            .by_name()
            .into_values()
            .filter(|migration| !ran.contains(migration.name))
            .collect()
    }

    /// Run a migration, then record it in `batch`. In a transaction step, both commit together.
    async fn run(&self, migration: &Migration, batch: i64) -> Result<()> {
        let name = migration.name;
        let run = async {
            match migration.step {
                Step::Transaction(step) => {
                    self.connection
                        .transaction(async |tx| {
                            step(tx).await?;
                            record(tx, name, batch).await
                        })
                        .await
                }
                Step::Connection(step) => {
                    step(&self.connection).await?;
                    self.connection
                        .transaction(async |tx| record(tx, name, batch).await)
                        .await
                }
            }
        };
        run.await
            .map_err(|error| error.for_boot(format!("migration `{name}` failed")))
    }

    /// Take the lock that keeps other runs on this database waiting, calling `waiting` first if
    /// another run holds it. A session of its own holds the lock, so it ends with that session, even
    /// when the run is cancelled or crashes. SQLite takes no lock: the `migrations` table's unique
    /// index stops a concurrent run from recording a migration twice.
    async fn lock(&self, waiting: impl FnOnce()) -> Result<Lock> {
        // Each query returns 1 when it takes the lock. PostgreSQL's key is an arbitrary constant...
        let try_lock = match self.connection.driver() {
            Driver::Postgres => "SELECT CAST(pg_try_advisory_lock(7015415614427787264) AS INTEGER)",
            // Named locks are server-wide, so the name includes the database's...
            Driver::MySql => "SELECT GET_LOCK(CONCAT('laravel_migrations:', MD5(DATABASE())), 0)",
            Driver::Sqlite => return Ok(Lock(None)),
        };

        // Idle and aged connections would close, and release the lock, during long migrations...
        let mut config = self.connection.configuration().clone();
        config.read = None;
        config.max_connections = 1;
        config.idle_timeout = None;
        config.max_lifetime = None;
        let session = crate::db::manager().connect(config)?;

        // Waiting in a statement would deadlock with `CREATE INDEX CONCURRENTLY` in the run that holds...
        // the lock, which waits for every statement in progress, so the wait polls between statements...
        let mut waiting = Some(waiting);
        while session.query(try_lock).scalar::<Option<i64>>().await? != Some(Some(1)) {
            if let Some(waiting) = waiting.take() {
                waiting();
            }
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        }
        Ok(Lock(Some(session)))
    }
}

/// A held migration lock. Release it once the run is done.
struct Lock(Option<AnyConnection>);

impl Lock {
    /// Release the lock by ending its session.
    async fn release(self) {
        if let Some(session) = self.0 {
            session.close().await;
        }
    }
}

async fn record(tx: &mut AnyTransaction<'_>, name: &str, batch: i64) -> Result<()> {
    crate::db::query!(tx, "INSERT INTO migrations (migration, batch) VALUES ({name}, {batch})")
        .insert()
        .await?;
    Ok(())
}
