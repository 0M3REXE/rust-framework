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
//! Booting the application prepares the slot. From then on, test mode lives in the connection's
//! pools, which [`Mode::Test`] builds. Queries and transactions don't know about it.
//!
//! [`ApplicationBuilder::refresh_database`]: crate::foundation::ApplicationBuilder::refresh_database

use std::fs::{File, OpenOptions, TryLockError};
use std::sync::{Arc, OnceLock};

use super::database::drop_all_tables;
#[cfg(any(feature = "database-postgres", feature = "database-mysql"))]
use super::missing_database::MissingDatabase;
use super::{Migrations, Migrator, fnv1a};
use crate::config::database::Source;
use crate::db::pools::Mode;
use crate::db::{AnyConnection, Backend, DatabaseManager, Entry};
use crate::{Error, Result};

/// What the application refreshes: its migrations, the connection they run on, and the slot that
/// connection borrowed.
pub(in crate::db) struct Refresh {
    migrations: Migrations,
    connection: String,
    slot: OnceLock<Slot>,
}

impl Refresh {
    pub(in crate::db) const fn new(migrations: Migrations, connection: String) -> Self {
        Self {
            migrations,
            connection,
            slot: OnceLock::new(),
        }
    }

    /// How the connection named `name` connects. Other connections and an in-memory database
    /// keep their configured database. Every connection runs in the test's transaction, except the
    /// refreshed one until it has a slot.
    pub(in crate::db) fn mode(&self, name: &str) -> Mode {
        if name != self.connection {
            return Mode::Test {
                database: None,
                pinned: true,
            };
        }
        let database = self.slot.get().map(|slot| Arc::clone(&slot.source));
        Mode::Test {
            pinned: database.is_some(),
            database,
        }
    }
}

/// Prepare the refreshed connection's database for a test, when the application boots: borrow a
/// slot, and claim it, rebuilding it first when it needs that.
pub(in crate::db) async fn prepare(manager: &DatabaseManager) -> Result<()> {
    let Some(refresh) = manager.refresh.get() else {
        return Ok(());
    };
    let entry = manager.entry(&refresh.connection)?;
    let connection = AnyConnection::new(Arc::clone(&entry))?;
    if is_in_memory(&entry) {
        // Each test's pool has its own in-memory database, which starts empty.
        return migrate(&connection, &refresh.migrations).await;
    }

    let slot = Slot::lease(&entry)?;
    let database = Arc::clone(&slot.source);
    let _ = refresh.slot.set(slot);
    let pinned = refresh.mode(&entry.name);
    let fingerprint = refresh.migrations.fingerprint();

    entry.connect_with(pinned.clone());
    if claim(&connection, &fingerprint).await? {
        return Ok(());
    }

    // Rebuild outside the test's transaction, after the claim's has rolled back.
    entry
        .connect_with(Mode::Test {
            database: Some(database),
            pinned: false,
        })
        .close()
        .await;
    let rebuilt = rebuild(&connection, &refresh.migrations, &fingerprint).await;
    entry.connect_with(pinned).close().await;
    rebuilt?;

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
    source: Arc<Source>,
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
                        source: Arc::new(database.slot(number)),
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
