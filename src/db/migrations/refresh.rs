//! Refreshing the database for tests, with [`ApplicationBuilder::refresh_database`].
//!
//! Each test borrows a database of its own, a slot, for as long as it runs. Slots are numbered
//! copies of the configured database, such as `laravel_test_1`, and a file lock marks the ones in
//! use, so tests on other threads and in other processes take other slots. Each connection runs
//! in a transaction that begins as it connects and never commits, so the slot is unchanged when
//! the test gives it back.
//!
//! A slot holds one row: the fingerprint of the migrations that built it. A test deletes the row
//! inside its transaction. When the delete finds no row, the migrations changed, or something
//! committed a previous test's transaction, such as DDL on MySQL, and the test rebuilds the slot.
//!
//! [`ApplicationBuilder::refresh_database`]: crate::foundation::ApplicationBuilder::refresh_database

use std::fs::{File, OpenOptions, TryLockError};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use futures_util::future::BoxFuture;
use tokio::sync::OnceCell;

use super::database::drop_all_tables;
#[cfg(any(feature = "database-postgres", feature = "database-mysql"))]
use super::missing_database::MissingDatabase;
use super::{Migrations, Migrator, fnv1a};
use crate::config::database::Source;
use crate::db::{AnyConnection, Backend, Entry};
use crate::{Error, Result};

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
    slot: OnceLock<Slot>,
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

    fn pin(&self, pinned: bool) {
        self.pinned.store(pinned, Ordering::Release);
    }

    /// The slot's database, which replaces the connection's own.
    pub(in crate::db) fn slot_source(&self) -> Option<&Source> {
        self.slot.get().map(|slot| &slot.source)
    }
}

tokio::task_local! {
    /// The connection being prepared. Its own queries, including a migration's connection-free
    /// `db::query!`, skip the wait for preparation.
    static PREPARING: u64;
}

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
    if entry.name != refresh.connection {
        entry.testing.pin(true);
        return Ok(());
    }
    if is_in_memory(entry) {
        // Each test's pool has its own in-memory database, which starts empty.
        return migrate(&connection, &refresh.migrations).await;
    }

    // A preparation that failed keeps its slot, so trying again doesn't take another.
    if entry.testing.slot.get().is_none() {
        let _ = entry.testing.slot.set(Slot::lease(entry)?);
    }
    let fingerprint = refresh.migrations.fingerprint();

    entry.testing.pin(true);
    if claim(&connection, &fingerprint).await? {
        return Ok(());
    }

    entry.disconnect();
    entry.testing.pin(false);
    let rebuilt = rebuild(&connection, &refresh.migrations, &fingerprint).await;
    entry.disconnect();
    rebuilt?;

    entry.testing.pin(true);
    if claim(&connection, &fingerprint).await? {
        return Ok(());
    }
    Err(Error::msg(
        500,
        format!(
            "database connection `{}` couldn't claim its rebuilt test database",
            entry.name
        ),
    ))
}

/// Delete the slot's fingerprint row in the test's transaction. Without a matching row, or when
/// the database reports that it or the table doesn't exist, the slot needs rebuilding. Errors
/// reaching the server, such as a timeout, are the test's to report.
async fn claim(connection: &AnyConnection, fingerprint: &str) -> Result<bool> {
    let claimed = crate::db::query!(
        connection,
        "DELETE FROM refreshed_database WHERE fingerprint = {fingerprint}"
    )
    .delete()
    .await;
    match claimed {
        Ok(rows) => Ok(rows == 1),
        Err(error)
            if error
                .downcast_ref::<sqlx::Error>()
                .is_some_and(|error| error.as_database_error().is_some()) =>
        {
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

/// Rebuild the slot's database from the migrations, creating it if it doesn't exist.
async fn rebuild(connection: &AnyConnection, migrations: &Migrations, fingerprint: &str) -> Result<()> {
    if let Err(error) = connection.query("SELECT 1").statement().await {
        create_missing_database(connection, error).await?;
    }
    drop_all_tables(connection).await?;
    migrate(connection, migrations).await?;
    connection
        .query("CREATE TABLE refreshed_database (fingerprint VARCHAR(16) NOT NULL)")
        .statement()
        .await?;
    crate::db::query!(
        connection,
        "INSERT INTO refreshed_database (fingerprint) VALUES ({fingerprint})"
    )
    .insert()
    .await?;
    Ok(())
}

#[cfg(any(feature = "database-postgres", feature = "database-mysql"))]
async fn create_missing_database(connection: &AnyConnection, error: Error) -> Result<()> {
    match MissingDatabase::from_error(connection, &error)? {
        Some(missing) => missing.create(connection).await,
        None => Err(error),
    }
}

#[cfg(not(any(feature = "database-postgres", feature = "database-mysql")))]
#[expect(clippy::unused_async, reason = "it matches the PostgreSQL and MySQL version")]
async fn create_missing_database(_: &AnyConnection, error: Error) -> Result<()> {
    Err(error)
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

/// A database that one test uses at a time, held by a lock on a file in the temporary directory.
struct Slot {
    source: Source,
    _lock: File,
}

impl Slot {
    /// Take the lowest-numbered slot no other test holds, which may be one that doesn't exist yet.
    fn lease(entry: &Entry) -> Result<Self> {
        let database = Database::of(entry)?;
        let directory = std::env::temp_dir().join("laravel-omega-test-databases");
        std::fs::create_dir_all(&directory)?;

        for number in 1.. {
            let path = directory.join(format!("{}-{number}.lock", database.key()));
            let file = OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(&path)?;
            match file.try_lock() {
                Ok(()) => {
                    return Ok(Self {
                        source: database.slot(number),
                        _lock: file,
                    });
                }
                Err(TryLockError::WouldBlock) => {}
                Err(TryLockError::Error(error)) => return Err(error.into()),
            }
        }
        unreachable!("some slot is always free")
    }
}

/// The database a connection's slots are numbered copies of.
enum Database {
    #[cfg(feature = "database-postgres")]
    Postgres(sqlx::postgres::PgConnectOptions, String),
    #[cfg(feature = "database-mysql")]
    MySql(sqlx::mysql::MySqlConnectOptions, String),
    #[cfg(feature = "database-sqlite")]
    Sqlite(sqlx::sqlite::SqliteConnectOptions, std::path::PathBuf),
}

impl Database {
    fn of(entry: &Entry) -> Result<Self> {
        let source = entry.writer_source();
        let unnamed = || {
            Error::msg(
                500,
                format!(
                    "database connection `{}` doesn't name a database to test with",
                    entry.name
                ),
            )
        };
        #[cfg(feature = "database-postgres")]
        if sqlx::Postgres::accepts(&source) {
            let options = sqlx::Postgres::options(&source, &entry.base_path, None)?;
            let name = options.get_database().ok_or_else(unnamed)?.to_owned();
            return Ok(Self::Postgres(options, name));
        }
        #[cfg(feature = "database-mysql")]
        if sqlx::MySql::accepts(&source) {
            let options = sqlx::MySql::options(&source, &entry.base_path, None)?;
            let name = options.get_database().ok_or_else(unnamed)?.to_owned();
            return Ok(Self::MySql(options, name));
        }
        #[cfg(feature = "database-sqlite")]
        if sqlx::Sqlite::accepts(&source) {
            let options = sqlx::Sqlite::options(&source, &entry.base_path, None)?;
            let path = options.get_filename().to_owned();
            return Ok(Self::Sqlite(options, path));
        }
        Err(unnamed())
    }

    /// The name of the slots' lock files, unique to the driver and the database's name or path.
    fn key(&self) -> String {
        let identity = match self {
            #[cfg(feature = "database-postgres")]
            Self::Postgres(_, name) => format!("postgres:{name}"),
            #[cfg(feature = "database-mysql")]
            Self::MySql(_, name) => format!("mysql:{name}"),
            #[cfg(feature = "database-sqlite")]
            Self::Sqlite(_, path) => format!("sqlite:{}", path.display()),
        };
        format!("{:016x}", fnv1a(identity.bytes()))
    }

    /// Slot `number`: `laravel_test_1` for `laravel_test`, or `database_1.sqlite` for `database.sqlite`.
    fn slot(&self, number: usize) -> Source {
        match self {
            #[cfg(feature = "database-postgres")]
            Self::Postgres(options, name) => Source::Postgres(options.clone().database(&format!("{name}_{number}"))),
            #[cfg(feature = "database-mysql")]
            Self::MySql(options, name) => Source::MySql(options.clone().database(&format!("{name}_{number}"))),
            #[cfg(feature = "database-sqlite")]
            Self::Sqlite(options, path) => {
                let stem = path.file_stem().unwrap_or_default().to_string_lossy();
                let file = match path.extension() {
                    Some(extension) => format!("{stem}_{number}.{}", extension.to_string_lossy()),
                    None => format!("{stem}_{number}"),
                };
                Source::Sqlite(
                    options
                        .clone()
                        .filename(path.with_file_name(file))
                        .create_if_missing(true),
                )
            }
        }
    }
}

/// Whether the connection is to an in-memory SQLite database, which each pool has its own of.
fn is_in_memory(entry: &Entry) -> bool {
    #[cfg(feature = "database-sqlite")]
    if sqlx::Sqlite::accepts(&entry.config.source) {
        use sqlx::ConnectOptions;

        return sqlx::Sqlite::options(&entry.config.source, &entry.base_path, None)
            .is_ok_and(|options| options.to_url_lossy().as_str().contains("mode=memory"));
    }
    let _ = entry;
    false
}
