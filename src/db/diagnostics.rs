use std::panic::Location;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::Result;

use super::{Backend, Connection, DatabaseManager, Entry};
use crate::time::ExactDuration;

/// A binding's Rust type and its optionally disclosed diagnostic value. Values are redacted by default.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Binding {
    /// The Rust type supplied to the native `SQLx` encoder.
    pub type_name: &'static str,
    /// The Debug representation, present only for an explicit `bind_visible` call.
    pub value: Option<String>,
}

/// Execution metadata for query listeners and query-error context.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct QueryInfo {
    /// The logical connection name.
    pub connection: String,
    /// The native driver name.
    pub driver: &'static str,
    /// SQL with its original placeholders. It never includes interpolated values.
    pub sql: String,
    /// Binding metadata in positional order.
    pub bindings: Vec<Binding>,
    /// Whether this is a read-routed operation. Writer overrides and transactions still take precedence.
    pub read: bool,
    /// Whether the query joined the transaction open on its connection, rather than running through `tx`.
    pub joined_transaction: bool,
    /// The time spent executing SQL, excluding pool acquisition.
    pub elapsed: ExactDuration,
    /// Where the application built the query, such as its `db::query!` call.
    pub location: &'static Location<'static>,
}

impl QueryInfo {
    /// The query's error, located where the application built the query.
    pub(super) fn error(&self, error: sqlx::Error) -> crate::Error {
        self.locate(anyhow::Error::new(error).context(self.clone()).into())
    }

    /// Points `error` at the application's query while keeping its trace for the debug page's application frame.
    pub(super) fn locate(&self, error: crate::Error) -> crate::Error {
        let trace = error.trace.clone();
        let mut error = error.at(self.location);
        error.trace = trace;

        error
    }
}

impl std::fmt::Display for QueryInfo {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "database query on `{}` ({}): {}",
            self.connection, self.driver, self.sql
        )
    }
}

/// Query errors carry it as context, which [`Error::downcast_ref`](crate::Error::downcast_ref) finds.
impl std::error::Error for QueryInfo {}

type Listener = Arc<dyn Fn(&QueryInfo) + Send + Sync>;
type Before = Arc<dyn Fn(&QueryInfo) -> Result<()> + Send + Sync>;
type BeforeTransaction = Arc<dyn Fn(&str, usize) -> Result<()> + Send + Sync>;

#[derive(Default)]
struct Hooks {
    listeners: Vec<Listener>,
    before: Vec<Before>,
    before_transaction: Vec<BeforeTransaction>,
}

#[derive(Default)]
pub(super) struct Diagnostics(Mutex<Hooks>);

impl Diagnostics {
    fn hooks(&self) -> MutexGuard<'_, Hooks> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn listen(&self, callback: impl Fn(&QueryInfo) + Send + Sync + 'static) {
        self.hooks().listeners.push(Arc::new(callback));
    }

    fn before(&self, callback: impl Fn(&QueryInfo) -> Result<()> + Send + Sync + 'static) {
        self.hooks().before.push(Arc::new(callback));
    }

    fn before_transaction(&self, callback: impl Fn(&str, usize) -> Result<()> + Send + Sync + 'static) {
        self.hooks().before_transaction.push(Arc::new(callback));
    }
}

impl Entry {
    pub(super) fn before_transaction(&self, level: usize) -> Result<()> {
        for callback in self.hooks(|hooks| &hooks.before_transaction) {
            callback(&self.name, level)?;
        }
        Ok(())
    }

    pub(super) fn before_query(&self, info: &QueryInfo) -> Result<()> {
        for callback in self.hooks(|hooks| &hooks.before) {
            callback(info)?;
        }
        Ok(())
    }

    pub(super) fn record_query(&self, info: &QueryInfo) {
        for listener in self.hooks(|hooks| &hooks.listeners) {
            listener(info);
        }
    }

    fn hooks<T: Clone>(&self, select: impl Fn(&Hooks) -> &Vec<T>) -> Vec<T> {
        [&self.global_diagnostics, &self.diagnostics]
            .into_iter()
            .flat_map(|diagnostics| select(&diagnostics.hooks()).clone())
            .collect()
    }
}

impl DatabaseManager {
    /// Guard each begin and savepoint on all connections.
    /// The guard receives the connection name and the current physical nesting level.
    pub fn before_starting_transaction(&self, callback: impl Fn(&str, usize) -> Result<()> + Send + Sync + 'static) {
        self.diagnostics.before_transaction(callback);
    }

    /// Observe successful managed queries on every connection, without exposing binding values by default.
    ///
    /// ```no_run
    /// # fn example(manager: &laravel::db::DatabaseManager) {
    /// manager.listen(|query| {
    ///     tracing::debug!(connection = %query.connection, sql = %query.sql, elapsed = ?query.elapsed);
    /// });
    /// # }
    /// ```
    pub fn listen(&self, callback: impl Fn(&QueryInfo) + Send + Sync + 'static) {
        self.diagnostics.listen(callback);
    }

    /// Run a synchronous guard before acquisition and execution on every managed connection.
    /// Returning an error prevents execution. Guards run outside framework locks.
    pub fn before_executing(&self, callback: impl Fn(&QueryInfo) -> Result<()> + Send + Sync + 'static) {
        self.diagnostics.before(callback);
    }
}

impl<DB: Backend> Connection<DB> {
    /// Guard each begin and savepoint before its SQL is sent.
    /// The guard receives the connection name and the current physical nesting level.
    pub fn before_starting_transaction(&self, callback: impl Fn(&str, usize) -> Result<()> + Send + Sync + 'static) {
        self.entry.diagnostics.before_transaction(callback);
    }

    /// Observe successful managed queries on this logical connection.
    pub fn listen(&self, callback: impl Fn(&QueryInfo) + Send + Sync + 'static) {
        self.entry.diagnostics.listen(callback);
    }

    /// Guard managed queries on this logical connection before acquisition and execution.
    pub fn before_executing(&self, callback: impl Fn(&QueryInfo) -> Result<()> + Send + Sync + 'static) {
        self.entry.diagnostics.before(callback);
    }
}

/// Whether a managed or native `SQLx` error represents a unique-constraint violation.
#[must_use]
pub fn is_unique_violation(error: &crate::Error) -> bool {
    matches!(error.downcast_ref::<sqlx::Error>(), Some(sqlx::Error::Database(error)) if error.is_unique_violation())
}

/// Server messages that mean the connection should be replaced. A failed-over primary keeps answering, but
/// as a read-only replica, and PlanetScale's proxies report a shard or branch they can't reach as an
/// ordinary error with only its message to go on.
const LOST_CONNECTION_MESSAGES: [&str; 14] = [
    // A MySQL replica, such as a primary demoted by a failover, and a server going away...
    "read-only option so it cannot execute this statement",
    "server is shutting down",
    // PlanetScale MySQL, through Vitess...
    "vtgate connection error: no healthy endpoints",
    "primary is not serving, there may be a reparent operation in progress",
    "current keyspace is being resharded",
    "no healthy tablet available",
    "transaction pool connection limit exceeded",
    // PlanetScale PostgreSQL and its PgBouncer...
    "no primary available for branch",
    "no replica available for branch",
    "no running members available for branch",
    "failed to connect to upstream",
    "failed to send startup message",
    "failed to read startup message",
    "canceling statement due to conflict with recovery",
];

/// Whether an error means the connection is broken or points at a server that can't serve it, such as a
/// demoted primary. Authentication and SQL errors do not qualify.
#[must_use]
pub fn is_lost_connection(error: &crate::Error) -> bool {
    match error.downcast_ref::<sqlx::Error>() {
        Some(sqlx::Error::Io(error)) => matches!(
            error.kind(),
            std::io::ErrorKind::UnexpectedEof
                | std::io::ErrorKind::ConnectionReset
                | std::io::ErrorKind::ConnectionAborted
                | std::io::ErrorKind::BrokenPipe
                | std::io::ErrorKind::NotConnected
        ),
        Some(sqlx::Error::Database(error)) => {
            is_lost_mysql_connection(error.as_ref())
                || error.code().is_some_and(|code| {
                    code.starts_with("08") || matches!(code.as_ref(), "25006" | "57P01" | "57P02" | "57P03")
                })
                || LOST_CONNECTION_MESSAGES
                    .iter()
                    .any(|message| error.message().contains(message))
        }
        _ => false,
    }
}

#[cfg(feature = "database-mysql")]
fn is_lost_mysql_connection(error: &dyn sqlx::error::DatabaseError) -> bool {
    // 4031 is ER_CLIENT_INTERACTION_TIMEOUT. Other lost connections surface as I/O errors or 08 states...
    error
        .try_downcast_ref::<sqlx::mysql::MySqlDatabaseError>()
        .is_some_and(|error| error.number() == 4031)
}

#[cfg(not(feature = "database-mysql"))]
fn is_lost_mysql_connection(_: &dyn sqlx::error::DatabaseError) -> bool {
    false
}
