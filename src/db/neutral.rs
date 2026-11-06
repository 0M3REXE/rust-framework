//! Runtime driver selection over the existing managed connections.

macro_rules! dispatch {
    ($receiver:expr, $kind:ident, $value:ident => $expression:expr) => {
        match $receiver {
            #[cfg(feature = "database-postgres")]
            $kind::Postgres($value) => $expression,
            #[cfg(feature = "database-mysql")]
            $kind::MySql($value) => $expression,
            #[cfg(feature = "database-sqlite")]
            $kind::Sqlite($value) => $expression,
        }
    };
    ($receiver:expr, $kind:ident, $value:ident => $expression:expr, $error:ident => $failed:expr) => {
        match $receiver {
            #[cfg(feature = "database-postgres")]
            $kind::Postgres($value) => $expression,
            #[cfg(feature = "database-mysql")]
            $kind::MySql($value) => $expression,
            #[cfg(feature = "database-sqlite")]
            $kind::Sqlite($value) => $expression,
            $kind::Failed($error) => $failed,
        }
    };
}

macro_rules! native_from {
    ($kind:ident $(<$lifetime:lifetime>)?, $postgres:ty, $mysql:ty, $sqlite:ty) => {
        #[cfg(feature = "database-postgres")]
        impl $(<$lifetime>)? From<$postgres> for $kind $(<$lifetime>)? {
            fn from(value: $postgres) -> Self { Self::Postgres(value) }
        }
        #[cfg(feature = "database-mysql")]
        impl $(<$lifetime>)? From<$mysql> for $kind $(<$lifetime>)? {
            fn from(value: $mysql) -> Self { Self::MySql(value) }
        }
        #[cfg(feature = "database-sqlite")]
        impl $(<$lifetime>)? From<$sqlite> for $kind $(<$lifetime>)? {
            fn from(value: $sqlite) -> Self { Self::Sqlite(value) }
        }
    };
}

mod json;
mod query;
mod row;
mod temporal;
mod transaction;
mod value;

use std::sync::Arc;

use crate::Result;
use crate::config::database::ConnectionConfig;

use super::{Backend, Connection, Entry, Literal, QueryInfo, sqlx};

pub use json::JsonElement;
pub use query::{AnyQuery, AnyQueryResult, AnyResultSet};
#[doc(hidden)]
pub use row::__decode_enum;
pub use row::{AnyRow, ColumnIndex, Decode, FromRow};
pub use transaction::AnyTransaction;
pub use value::Nullable;
pub(crate) use value::text_newtype;
pub use value::{EncodedJson, Value};

/// The database dialect selected by a logical connection.
///
/// MySQL and MariaDB share a driver, but each has statements the other rejects, so they're separate
/// dialects. A `mariadb://` URL or
/// [`ConnectionConfig::mariadb`](crate::config::database::ConnectionConfig::mariadb) selects MariaDB.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Driver {
    /// PostgreSQL.
    Postgres,
    /// MySQL.
    MySql,
    /// MariaDB.
    MariaDb,
    /// SQLite.
    Sqlite,
}

impl Driver {
    /// Whether an insert can return the row it inserted, with `returning`. MariaDB can from 10.5,
    /// and the bundled SQLite from 3.35.
    pub(crate) const fn returns_inserted_rows(self) -> bool {
        !matches!(self, Self::MySql)
    }
}

/// A cloneable, driver-neutral handle that shares the typed connection's pools and identity.
///
/// ```no_run
/// # async fn example() -> laravel::Result<()> {
/// let connection = laravel::db::default_connection()?;
/// let email = "taylor@example.com";
/// let user = laravel::db::query!(connection, "SELECT email FROM users WHERE email = {email}")
///     .select_one().await?;
/// if let Some(user) = user {
///     let email: String = user.try_get("email")?;
/// }
/// # Ok(()) }
/// ```
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum AnyConnection {
    /// A managed PostgreSQL connection.
    #[cfg(feature = "database-postgres")]
    Postgres(Connection<sqlx::Postgres>),
    /// A managed MySQL connection.
    #[cfg(feature = "database-mysql")]
    MySql(Connection<sqlx::MySql>),
    /// A managed SQLite connection.
    #[cfg(feature = "database-sqlite")]
    Sqlite(Connection<sqlx::Sqlite>),
}

native_from!(
    AnyConnection,
    Connection<sqlx::Postgres>,
    Connection<sqlx::MySql>,
    Connection<sqlx::Sqlite>
);

impl AnyConnection {
    pub(super) fn new(entry: Arc<Entry>) -> Result<Self> {
        #[cfg(feature = "database-postgres")]
        if sqlx::Postgres::accepts(&entry.config.source) {
            return Connection::<sqlx::Postgres>::new(entry).map(Into::into);
        }
        #[cfg(feature = "database-mysql")]
        if sqlx::MySql::accepts(&entry.config.source) {
            return Connection::<sqlx::MySql>::new(entry).map(Into::into);
        }
        #[cfg(feature = "database-sqlite")]
        if sqlx::Sqlite::accepts(&entry.config.source) {
            return Connection::<sqlx::Sqlite>::new(entry).map(Into::into);
        }

        Err(crate::abort_with(
            500,
            format!(
                "database connection `{}` uses an unsupported or disabled driver",
                entry.name
            ),
        ))
    }

    /// A handle whose queries don't join an open transaction on this connection.
    /// See [`Connection::outside_transaction`].
    #[must_use]
    pub fn outside_transaction(self) -> Self {
        dispatch!(self, AnyConnection, connection => connection.outside_transaction().into())
    }

    /// Whether this task's queries on this connection join an open transaction.
    pub(crate) fn in_transaction(&self) -> bool {
        dispatch!(self, AnyConnection, connection => connection.in_transaction())
    }

    /// Where writes go: a test's own database, the writer's URL, or the connection's source.
    #[cfg(any(feature = "database-postgres", feature = "database-mysql"))]
    pub(crate) fn writer_source(&self) -> crate::config::database::Source {
        dispatch!(self, AnyConnection, connection => connection.entry.writer_source())
    }

    /// The logical connection name, without opening the database.
    #[must_use]
    pub fn name(&self) -> &str {
        dispatch!(self, AnyConnection, connection => connection.name())
    }

    /// The selected dialect, without opening the database.
    #[must_use]
    pub fn driver(&self) -> Driver {
        dispatch!(self, AnyConnection, connection => connection.driver())
    }

    /// The native driver's name, without opening the database.
    #[must_use]
    pub const fn driver_name(&self) -> &'static str {
        dispatch!(self, AnyConnection, connection => connection.driver_name())
    }

    /// This handle's immutable connection definition. Do not log it, because it may contain credentials.
    #[must_use]
    pub fn configuration(&self) -> &ConnectionConfig {
        dispatch!(self, AnyConnection, connection => connection.configuration())
    }

    /// Recover typed access to the same identity and pools, without opening the database.
    ///
    /// # Errors
    /// Fails if the selected driver does not match `DB`.
    pub fn typed<DB: Backend>(&self) -> Result<Connection<DB>> {
        dispatch!(self, AnyConnection, connection => connection.retyped())
    }

    /// Prepare SQL with this connection's native positional placeholders.
    /// Prefer `db::query!` to generate placeholders from captured variables.
    #[track_caller]
    pub fn query(&self, sql: impl sqlx::SqlSafeStr) -> AnyQuery<'static> {
        dispatch!(self, AnyConnection, connection => connection.query(sql).into())
    }

    /// Begin a writer transaction using the existing driver's lifecycle and cancellation rules.
    ///
    /// # Errors
    /// Fails on writer acquisition or transaction startup.
    pub async fn begin(&self) -> Result<AnyTransaction<'static>> {
        dispatch!(self, AnyConnection, connection => connection.begin().await.map(Into::into))
    }

    /// Run a callback in a writer transaction, committing success and rolling back errors.
    ///
    /// # Errors
    /// Returns startup, callback, commit, rollback or deferred callback failures.
    pub async fn transaction<T, F>(&self, callback: F) -> Result<T>
    where
        F: AsyncFnOnce(&mut AnyTransaction<'_>) -> Result<T>,
    {
        super::transaction::run_once(self.begin(), callback).await
    }

    /// Retry the complete transaction after a classified concurrency failure.
    /// `attempts` counts the first attempt, and each attempt calls a fresh clone of the closure.
    /// Confirmed commits and deferred callback failures never retry. See
    /// [`Connection::transaction_with_attempts`](super::Connection::transaction_with_attempts) for the
    /// errors that retry.
    ///
    /// # Errors
    /// Returns invalid attempt counts, exhaustion or non-retryable errors.
    pub async fn transaction_with_attempts<T, F>(&self, attempts: u32, callback: F) -> Result<T>
    where
        F: AsyncFnOnce(&mut AnyTransaction<'_>) -> Result<T> + Clone,
    {
        let (attempts, retryable) = dispatch!(self, AnyConnection, connection => connection.retry_policy(attempts));
        super::transaction::run(attempts, || self.begin(), callback, retryable).await
    }

    /// Force reads onto the writer in the current application scope.
    ///
    /// # Panics
    /// Panics outside application context. Use the per-query override there.
    #[track_caller]
    pub fn use_write_connection_when_reading(&self, value: bool) -> &Self {
        dispatch!(self, AnyConnection, connection => { connection.use_write_connection_when_reading(value); });
        self
    }

    /// Whether this logical connection is marked modified in the current scope.
    #[must_use]
    pub fn has_modified_records(&self) -> bool {
        dispatch!(self, AnyConnection, connection => connection.has_modified_records())
    }

    /// Set scoped modification state for native writes or side-effecting reads.
    ///
    /// # Panics
    /// Panics outside application context.
    #[track_caller]
    pub fn set_record_modification_state(&self, value: bool) {
        dispatch!(self, AnyConnection, connection => connection.set_record_modification_state(value));
    }

    /// Retire pools without canceling checked-out transactions. Clones reconnect lazily.
    pub fn disconnect(&self) {
        dispatch!(self, AnyConnection, connection => connection.disconnect());
    }

    /// Close pools and await checked-out connections without initializing unused endpoints.
    pub async fn close(&self) {
        dispatch!(self, AnyConnection, connection => connection.close().await);
    }

    /// Query the writer's version using managed diagnostics and routing.
    ///
    /// # Errors
    /// Fails on acquisition, query execution or decoding.
    pub async fn server_version(&self) -> Result<String> {
        dispatch!(self, AnyConnection, connection => connection.server_version().await)
    }

    /// Escape a primitive value, not an identifier, using the selected driver.
    ///
    /// # Errors
    /// Rejects unsupported literal values, such as non-finite floats or text that contains NUL.
    pub fn escape<'a>(&self, value: impl Into<Literal<'a>>) -> Result<sqlx::SqlStr> {
        dispatch!(self, AnyConnection, connection => connection.escape(value))
    }

    /// Observe successful managed queries, with redacted binding values by default.
    pub fn listen(&self, callback: impl Fn(&QueryInfo) + Send + Sync + 'static) {
        dispatch!(self, AnyConnection, connection => connection.listen(callback));
    }

    /// Guard managed execution. Returning an error prevents acquisition and execution.
    pub fn before_executing(&self, callback: impl Fn(&QueryInfo) -> Result<()> + Send + Sync + 'static) {
        dispatch!(self, AnyConnection, connection => connection.before_executing(callback));
    }

    /// Guard transaction startup and savepoint creation before they execute.
    pub fn before_starting_transaction(&self, callback: impl Fn(&str, usize) -> Result<()> + Send + Sync + 'static) {
        dispatch!(self, AnyConnection, connection => connection.before_starting_transaction(callback));
    }
}
