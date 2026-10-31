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
use std::sync::{Arc, PoisonError};

use super::database::drop_all_tables;
#[cfg(any(feature = "database-postgres", feature = "database-mysql"))]
use super::missing_database::MissingDatabase;
use super::{Migrations, Migrator};
use crate::config::database::Source;
use crate::db::pools::Mode;
use crate::db::{AnyConnection, Backend, DatabaseManager, Entry};
use crate::{Error, Result};

/// Registered by [`ApplicationBuilder::refresh_database`], so the database provider refreshes the
/// database when the application boots.
///
/// [`ApplicationBuilder::refresh_database`]: crate::foundation::ApplicationBuilder::refresh_database
pub(crate) struct RefreshDatabase;

/// The connection a test refreshes, and the slot it borrowed. An in-memory database has no slot.
pub(in crate::db) struct Refresh {
    connection: String,
    slot: Option<Slot>,
}

impl Refresh {
    /// How the connection named `name` connects. Every connection runs in the test's transaction,
    /// except an in-memory database, which each pool has its own of, so the test's queries and the
    /// ones outside its transaction must share one connection.
    pub(in crate::db) fn mode(&self, name: &str) -> Mode {
        if name != self.connection {
            return Mode::Test {
                database: None,
                pinned: true,
            };
        }
        Mode::Test {
            database: self.slot.as_ref().map(|slot| Arc::clone(&slot.source)),
            pinned: self.slot.is_some(),
        }
    }
}

/// Refresh the default connection's database for a test: borrow a slot, switch every connection
/// to the test's pools, and claim the slot, rebuilding it first when it needs that.
pub(in crate::db) async fn refresh(manager: &DatabaseManager, migrations: &Migrations) -> Result<()> {
    let name = manager.default_connection_name();
    let entry = manager.entry(&name)?;
    let slot = Slot::lease(&entry)?;
    let refresh = manager.refresh.get_or_init(|| Refresh { connection: name, slot });
    let entries: Vec<_> = {
        let registry = manager.registry.lock().unwrap_or_else(PoisonError::into_inner);
        registry.connections.values().cloned().collect()
    };
    for entry in entries {
        entry.connect_with(refresh.mode(&entry.name));
    }

    let connection = AnyConnection::new(Arc::clone(&entry))?;
    let Some(slot) = &refresh.slot else {
        return migrate(&connection, migrations).await;
    };
    let fingerprint = fingerprint(migrations);
    if claim(&connection, &fingerprint).await? {
        return Ok(());
    }

    // Rebuild outside the test's transaction, once the claim's has rolled back.
    let unpinned = Mode::Test {
        database: Some(Arc::clone(&slot.source)),
        pinned: false,
    };
    entry.connect_with(unpinned).close().await;
    let rebuilt = rebuild(manager, &connection, migrations, &fingerprint).await;
    entry.connect_with(refresh.mode(&entry.name)).close().await;
    rebuilt?;

    if claim(&connection, &fingerprint).await? {
        return Ok(());
    }
    Err(crate::abort_with(
        500,
        format!(
            "database connection `{}` couldn't claim its rebuilt test database",
            entry.name
        ),
    ))
}

/// A hash of every migration's name and contents, which changes when a migration is added,
/// removed or edited.
fn fingerprint(migrations: &Migrations) -> String {
    let bytes = migrations.by_name().into_values().flat_map(|migration| {
        let name = migration.name.bytes().chain([0]);
        name.chain(migration.checksum.to_le_bytes())
    });
    format!("{:016x}", fnv1a(bytes))
}

/// The 64-bit FNV-1a hash, which `migrations!` also computes for each file.
fn fnv1a(bytes: impl IntoIterator<Item = u8>) -> u64 {
    bytes.into_iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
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
async fn rebuild(
    manager: &DatabaseManager,
    connection: &AnyConnection,
    migrations: &Migrations,
    fingerprint: &str,
) -> Result<()> {
    if let Err(error) = connection.query("SELECT 1").statement().await {
        create_missing_database(manager, connection, error).await?;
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
async fn create_missing_database(manager: &DatabaseManager, connection: &AnyConnection, error: Error) -> Result<()> {
    match MissingDatabase::from_error(connection, &error)? {
        Some(missing) => missing.create(manager).await,
        None => Err(error),
    }
}

#[cfg(not(any(feature = "database-postgres", feature = "database-mysql")))]
#[expect(clippy::unused_async, reason = "it matches the PostgreSQL and MySQL version")]
async fn create_missing_database(_: &DatabaseManager, _: &AnyConnection, error: Error) -> Result<()> {
    Err(error)
}

/// Run every migration on an empty database, in one batch.
async fn migrate(connection: &AnyConnection, migrations: &Migrations) -> Result<()> {
    let migrator = Migrator {
        connection: connection.clone(),
        migrations,
    };
    migrator.create_table().await?;
    for migration in migrator.pending(&[]) {
        migrator.run(migration, 1).await?;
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
    /// An in-memory database needs none.
    fn lease(entry: &Entry) -> Result<Option<Self>> {
        if is_in_memory(entry) {
            return Ok(None);
        }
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
                    return Ok(Some(Self {
                        source: Arc::new(database.slot(number)),
                        _lock: file,
                    }));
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
            crate::abort_with(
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
