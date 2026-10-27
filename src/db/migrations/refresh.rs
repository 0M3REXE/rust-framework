//! Refreshing the database for tests, with [`ApplicationBuilder::refresh_database`].
//!
//! The first query on a connection prepares it. The default connection's database is migrated
//! when its migrations changed since it was last migrated. After that, each physical connection
//! begins a transaction as it connects, and nothing commits it. The application's own transactions
//! become savepoints inside it, and the test's changes disappear when its connections close.
//!
//! [`ApplicationBuilder::refresh_database`]: crate::foundation::ApplicationBuilder::refresh_database

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use futures_util::future::BoxFuture;
use tokio::sync::OnceCell;

use super::database::drop_all_tables;
#[cfg(any(feature = "database-postgres", feature = "database-mysql"))]
use super::missing_database::MissingDatabase;
use super::{Migrations, Migrator};
use crate::Result;
use crate::config::database::Source;
use crate::db::sqlx::AssertSqlSafe;
use crate::db::{AnyConnection, Driver, Entry};

/// What the application refreshes: its migrations, and the connection they run on.
pub(in crate::db) struct Refresh {
    migrations: Migrations,
    connection: String,
}

impl Refresh {
    pub(in crate::db) const fn new(migrations: Migrations, connection: String) -> Self {
        Self { migrations, connection }
    }
}

/// A connection's test state. The manager shares `refresh` with every connection it defines.
#[derive(Default)]
pub(in crate::db) struct Testing {
    refresh: Arc<OnceLock<Refresh>>,
    prepared: OnceCell<()>,
    pinned: Arc<AtomicBool>,
}

impl Testing {
    pub(in crate::db) fn new(refresh: Arc<OnceLock<Refresh>>) -> Self {
        Self {
            refresh,
            ..Self::default()
        }
    }

    /// Whether the application refreshes the database. Its connections then use one physical
    /// connection each, and read from the writer.
    pub(in crate::db) fn is_enabled(&self) -> bool {
        self.refresh.get().is_some()
    }

    /// Whether new physical connections begin the test's transaction.
    pub(in crate::db) fn pinned(&self) -> &Arc<AtomicBool> {
        &self.pinned
    }

    pub(in crate::db) fn is_pinned(&self) -> bool {
        self.pinned.load(Ordering::Acquire)
    }
}

tokio::task_local! {
    /// The connection being prepared. Its own queries, including a migration's connection-free
    /// `db::query!`, skip the wait for preparation.
    static PREPARING: u64;
}

/// The databases this process has migrated or found up to date, by URL and fingerprint. Later
/// tests skip the check, so they open no extra connection.
static CHECKED: Mutex<Vec<(String, u32)>> = Mutex::new(Vec::new());

/// The preparation the connection needs before its first query, if any. It's boxed, so the
/// queries that wait for it don't grow, and preparation's own queries can come back here.
pub(in crate::db) fn ready(entry: &Arc<Entry>) -> Option<BoxFuture<'_, Result<()>>> {
    let refresh = entry.testing.refresh.get()?;
    if entry.testing.prepared.initialized() || PREPARING.try_with(|id| *id == entry.id).unwrap_or(false) {
        return None;
    }
    Some(Box::pin(async move {
        entry
            .testing
            .prepared
            .get_or_try_init(|| PREPARING.scope(entry.id, prepare(entry, refresh)))
            .await?;
        Ok(())
    }))
}

async fn prepare(entry: &Arc<Entry>, refresh: &Refresh) -> Result<()> {
    let connection = AnyConnection::new(Arc::clone(entry))?;
    if is_in_memory(&connection) {
        // Each test's pool has its own in-memory database, which starts empty.
        if entry.name == refresh.connection {
            migrate(&connection, &refresh.migrations).await?;
        }
        return Ok(());
    }

    if entry.name == refresh.connection {
        let fingerprint = refresh.migrations.fingerprint();
        let key = match &entry.config.source {
            Source::Url(url) => Some((url.clone(), fingerprint)),
            _ => None,
        };
        let checked = key
            .as_ref()
            .is_some_and(|key| CHECKED.lock().unwrap_or_else(PoisonError::into_inner).contains(key));
        if !checked {
            let migrated = migrate_if_changed(&connection, &refresh.migrations, fingerprint).await;
            // Closing the preparation's connection releases the lock even when a migration failed,
            // and the test's own connection then begins its transaction as it connects.
            entry.disconnect();
            migrated?;
            if let Some(key) = key {
                CHECKED.lock().unwrap_or_else(PoisonError::into_inner).push(key);
            }
        }
    }

    entry.testing.pinned.store(true, Ordering::Release);
    Ok(())
}

/// Migrate a fresh database when its migrations changed since it was last migrated, or it never was.
/// A lock keeps other test processes from migrating the database at the same time.
async fn migrate_if_changed(connection: &AnyConnection, migrations: &Migrations, fingerprint: u32) -> Result<()> {
    lock(connection, true).await?;
    if stored_fingerprint(connection).await? != Some(fingerprint) {
        drop_all_tables(connection).await?;
        migrate(connection, migrations).await?;
        store_fingerprint(connection, fingerprint).await?;
    }
    lock(connection, false).await
}

/// Take or release the lock. It belongs to the session, and preparation uses one physical connection.
async fn lock(connection: &AnyConnection, take: bool) -> Result<()> {
    let sql = match (connection.driver(), take) {
        (Driver::Postgres, true) => "SELECT pg_advisory_lock(hashtext('laravel:refresh:' || current_database()))",
        (Driver::Postgres, false) => "SELECT pg_advisory_unlock(hashtext('laravel:refresh:' || current_database()))",
        (Driver::MySql, true) => "SELECT GET_LOCK(CONCAT('laravel:refresh:', DATABASE()), -1)",
        (Driver::MySql, false) => "SELECT RELEASE_LOCK(CONCAT('laravel:refresh:', DATABASE()))",
        (Driver::Sqlite, _) => return Ok(()),
    };
    match connection.query(sql).statement().await {
        Ok(_) => Ok(()),
        Err(error) if take => {
            create_missing_database(connection, error).await?;
            connection.query(sql).statement().await.map(drop)
        }
        Err(error) => Err(error),
    }
}

#[cfg(any(feature = "database-postgres", feature = "database-mysql"))]
async fn create_missing_database(connection: &AnyConnection, error: crate::Error) -> Result<()> {
    match MissingDatabase::from_error(connection, &error)? {
        Some(missing) => missing.create(connection).await,
        None => Err(error),
    }
}

#[cfg(not(any(feature = "database-postgres", feature = "database-mysql")))]
#[expect(clippy::unused_async, reason = "it matches the PostgreSQL and MySQL version")]
async fn create_missing_database(_: &AnyConnection, error: crate::Error) -> Result<()> {
    Err(error)
}

/// The fingerprint of the migrations that last ran, kept where `migrate:fresh` drops it: in the
/// `migrations` table's comment, or SQLite's `user_version`.
async fn stored_fingerprint(connection: &AnyConnection) -> Result<Option<u32>> {
    let sql = match connection.driver() {
        Driver::Postgres => "SELECT obj_description(to_regclass('migrations'), 'pg_class')",
        Driver::MySql => {
            "SELECT CAST(TABLE_COMMENT AS CHAR) FROM information_schema.tables \
             WHERE table_schema = DATABASE() AND table_name = 'migrations'"
        }
        Driver::Sqlite => "SELECT CAST(user_version AS TEXT) FROM pragma_user_version",
    };
    let stored = connection.query(sql).scalar::<Option<String>>().await?.flatten();
    Ok(stored.and_then(|stored| match connection.driver() {
        // `user_version` is a signed 32-bit integer.
        Driver::Sqlite => stored.parse::<i32>().ok().map(i32::cast_unsigned),
        Driver::Postgres | Driver::MySql => stored.parse().ok(),
    }))
}

async fn store_fingerprint(connection: &AnyConnection, fingerprint: u32) -> Result<()> {
    let sql = match connection.driver() {
        Driver::Postgres => format!("COMMENT ON TABLE migrations IS '{fingerprint}'"),
        Driver::MySql => format!("ALTER TABLE migrations COMMENT = '{fingerprint}'"),
        Driver::Sqlite => format!("PRAGMA user_version = {}", fingerprint.cast_signed()),
    };
    connection.query(AssertSqlSafe(sql)).statement().await?;
    Ok(())
}

async fn migrate(connection: &AnyConnection, migrations: &Migrations) -> Result<()> {
    let migrator = Migrator::new(connection.clone(), migrations);
    migrator.create_table().await?;
    let ran = migrator.ran().await?;
    let batch = ran.iter().map(|ran| ran.batch).max().unwrap_or(0) + 1;
    for migration in migrator.pending(&ran) {
        migrator.run(migration, batch).await?;
    }
    Ok(())
}

/// Whether the connection is to an in-memory SQLite database, which each pool has its own of.
fn is_in_memory(connection: &AnyConnection) -> bool {
    match connection {
        #[cfg(feature = "database-sqlite")]
        AnyConnection::Sqlite(connection) => {
            use sqlx::ConnectOptions;

            let entry = &connection.entry;
            <sqlx::Sqlite as crate::db::Backend>::options(&entry.config.source, &entry.base_path, None)
                .is_ok_and(|options| options.to_url_lossy().as_str().contains("mode=memory"))
        }
        #[cfg(any(feature = "database-postgres", feature = "database-mysql"))]
        _ => false,
    }
}
