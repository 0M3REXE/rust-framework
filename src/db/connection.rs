use std::fmt;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use sqlx::Pool;
use sqlx::pool::PoolConnection;

use crate::{Error, Result};

use super::callbacks::Enclosing;
use super::pools::Pools;
use super::query::Source;
use super::routing::RoutingState;
use super::transaction::Joined;
use super::{Backend, Driver, Entry, Query, Transaction};

/// A cheap, cloneable handle to a logical connection's lazy reader and writer pools.
pub struct Connection<DB: Backend> {
    pub(super) entry: Arc<Entry>,
    outside_transaction: bool,
    backend: std::marker::PhantomData<DB>,
}

/// The pools a connection comes from: the reader, routed by the request's state, or the writer.
#[derive(Clone, Copy)]
enum Side<'a> {
    Reader(Option<&'a RoutingState>),
    Writer,
}

impl<DB: Backend> Connection<DB> {
    pub(super) fn new(entry: Arc<Entry>) -> Result<Self> {
        if !DB::accepts(&entry.config.source) {
            return Err(crate::abort_with(
                500,
                format!("database connection `{}` doesn't use {}", entry.name, DB::NAME),
            ));
        }

        Ok(Self {
            entry,
            outside_transaction: false,
            backend: std::marker::PhantomData,
        })
    }

    /// The same handle for another backend, keeping its transaction opt-out.
    pub(super) fn retyped<Other: Backend>(&self) -> Result<Connection<Other>> {
        Ok(Connection {
            outside_transaction: self.outside_transaction,
            ..Connection::new(Arc::clone(&self.entry))?
        })
    }

    /// A handle whose queries don't join an open transaction on this connection. They run on another
    /// pooled connection, so they don't see the transaction's uncommitted rows, and a transaction's
    /// rollback doesn't undo them. The database cache's locks use this, so other processes see a lock
    /// while the transaction that took it is still open.
    ///
    /// A query outside the transaction waits for rows the transaction has locked. On SQLite, any write
    /// waits for the transaction, because SQLite allows one writer at a time.
    ///
    /// ```no_run
    /// # async fn example() -> laravel::Result<()> {
    /// use laravel::db;
    ///
    /// db::transaction(async |tx| {
    ///     let audit = db::default_connection()?.outside_transaction();
    ///     audit.query("INSERT INTO audits (action) VALUES ('attempt')").insert().await?;
    ///     db::query!(tx, "UPDATE accounts SET balance = balance - 10 WHERE id = 1").update().await?;
    ///     Ok(())
    /// })
    /// .await?;
    /// # Ok(()) }
    /// ```
    #[must_use]
    pub const fn outside_transaction(mut self) -> Self {
        self.outside_transaction = true;
        self
    }

    /// The name this handle was registered under, or `on-demand` for an unregistered connection.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.entry.name
    }

    /// The native driver's name, without opening a physical connection.
    #[must_use]
    pub const fn driver_name(&self) -> &'static str {
        DB::NAME
    }

    /// The selected dialect, without opening a physical connection. MySQL and MariaDB share a backend,
    /// and the connection's source tells them apart.
    #[must_use]
    pub fn driver(&self) -> Driver {
        self.entry.driver::<DB>()
    }

    /// This handle's immutable definition, including any runtime registration overrides.
    /// The definition's source may contain credentials. Do not serialize or log it.
    #[must_use]
    pub fn configuration(&self) -> &crate::config::database::ConnectionConfig {
        &self.entry.config
    }

    /// Get a cheap clone of the native writer pool. No physical connection opens until you acquire one.
    /// Native queries bypass modification bookkeeping and host failover. Laravel Rust does not close a
    /// clone that outlives every handle to this connection. That pool closes when its last clone drops.
    ///
    /// # Errors
    /// Fails when the writer source or pool settings are invalid, or the pool is closed.
    pub async fn pool(&self) -> Result<Pool<DB>> {
        self.entry
            .pools()
            .writer
            .pool::<DB>(&self.entry, self.entry.config.write.as_ref(), None)
            .await
    }

    /// Get the native pool selected for reads, respecting this scope's writer overrides and sticky state.
    /// Outside application context, reads use the writer. This method opens no physical connection.
    ///
    /// # Errors
    /// Fails when the selected endpoint's configuration is invalid, or its pool is closed.
    pub async fn read_pool(&self) -> Result<Pool<DB>> {
        let state = self.entry.routing();
        match &self.entry.pools().reader {
            Some(reader) if !self.uses_writer(state.as_deref(), false) => {
                reader
                    .pool::<DB>(&self.entry, self.entry.config.read.as_ref(), state.as_deref())
                    .await
            }
            _ => self.pool().await,
        }
    }

    fn uses_writer(&self, state: Option<&RoutingState>, force_write: bool) -> bool {
        force_write || state.is_none_or(|state| state.uses_writer(self.entry.config.sticky))
    }

    /// Acquire a writer connection, opening it on first use. Native queries bypass modification bookkeeping.
    ///
    /// # Errors
    /// Fails on invalid configuration, connection failure, acquisition timeout, or a closed pool. Fails
    /// straight away inside a pending transaction of this connection, because the native connection
    /// would work beside the transaction rather than in it. Use [`Transaction::native`] there, or
    /// [`Self::outside_transaction`] for a connection beside the transaction.
    pub async fn acquire(&self) -> Result<PoolConnection<DB>> {
        if self.joined(None)?.is_some() {
            return Err(crate::abort_with(
                500,
                format!(
                    "database connection `{}` has a transaction open, and a native connection from its pool \
                     would work outside it; use `Transaction::native` for the transaction's connection, or \
                     `outside_transaction()` for one beside it",
                    self.entry.name
                ),
            ));
        }
        self.acquire_from(Side::Writer).await
    }

    /// Acquire from `side`'s pools. A lost connection replaces the pools and closes the old ones,
    /// which fails every wait on them, so a closed wait moves to the new pools...
    async fn acquire_from(&self, side: Side<'_>) -> Result<PoolConnection<DB>> {
        let pools = self.entry.pools();
        let acquired = self.acquire_in(&pools, side).await;
        let current = self.entry.pools();
        match acquired {
            Err(error)
                if !Arc::ptr_eq(&pools, &current)
                    && matches!(error.downcast_ref::<sqlx::Error>(), Some(sqlx::Error::PoolClosed)) =>
            {
                self.acquire_in(&current, side).await
            }
            acquired => acquired,
        }
    }

    async fn acquire_in(&self, pools: &Pools, side: Side<'_>) -> Result<PoolConnection<DB>> {
        let config = &self.entry.config;
        let (group, endpoint, state) = match (side, &pools.reader, &pools.outside_transaction) {
            (Side::Reader(state), Some(reader), _) => (reader, config.read.as_ref(), state),
            (_, _, Some(outside)) if self.outside_transaction => (outside, config.write.as_ref(), None),
            _ => (&pools.writer, config.write.as_ref(), None),
        };
        group.acquire::<DB>(&self.entry, endpoint, state).await
    }

    /// The open transaction level that this handle's queries join in the current task, if any.
    ///
    /// # Errors
    /// Fails when another task, such as the one that spawned this task, runs the transaction. A query
    /// there would take turns with the transaction's own queries and could outlive the transaction.
    pub(super) fn joined(&self, sql: Option<&str>) -> Result<Option<Joined<DB>>> {
        if self.outside_transaction {
            return Ok(None);
        }
        match super::callbacks::enclosing(self.entry.id) {
            Enclosing::Outside => Ok(None),
            Enclosing::Joins(frame) => Ok(Joined::from_frame(frame)),
            Enclosing::OtherTask => {
                let query = sql.map_or_else(|| "this query".to_owned(), |sql| format!("the query `{sql}`"));
                Err(crate::abort_with(
                    500,
                    format!(
                        "database connection `{}` has a transaction open in another task, such as the one that \
                         spawned this task, and {query} can't join it from here; await the work inside the \
                         transaction instead of spawning it, spawn it after the transaction, or use \
                         `task::background` to run it outside the transaction",
                        self.entry.name
                    ),
                ))
            }
        }
    }

    /// Whether this task's queries on this handle join an open transaction.
    pub(super) fn in_transaction(&self) -> bool {
        matches!(self.joined(None), Ok(Some(_)))
    }

    /// How many attempts a transaction gets, and which errors retry it. Inside a pending transaction of
    /// this connection, it runs once in a savepoint, because a deadlock aborts the whole transaction.
    pub(super) fn retry_policy(&self, attempts: u32) -> (u32, fn(&Error) -> bool) {
        let attempts = if self.in_transaction() {
            attempts.min(1)
        } else {
            attempts
        };
        (attempts, DB::retryable)
    }

    pub(super) async fn acquire_read(
        &self,
        state: Option<&RoutingState>,
        force_write: bool,
    ) -> Result<PoolConnection<DB>> {
        if self.entry.pools().reader.is_some() && !self.uses_writer(state, force_write) {
            return self.acquire_from(Side::Reader(state)).await;
        }
        self.acquire().await
    }

    /// Begin a transaction pinned to one writer connection. Queries on this connection join it while
    /// this task runs its [`scope`](Transaction::scope). Inside a pending transaction of this connection,
    /// the new transaction is a savepoint in it, which commits with the outer transaction.
    /// Inside another connection's transaction closure, the new transaction is a separate physical transaction.
    /// Its after-commit callbacks follow its own outcome.
    /// Canceling the creation discards the physical connection instead of returning uncertain state to the pool.
    ///
    /// # Errors
    /// Fails when acquiring the writer or starting the transaction fails, or when another task, such as
    /// the one that spawned this task, runs a pending transaction of this connection.
    pub async fn begin(&self) -> Result<Transaction<'static, DB>> {
        if let Some(joined) = self.joined(None)? {
            self.entry.before_transaction(joined.pinned.depth)?;
            let frame = Arc::clone(&joined.frame);
            return Transaction::new(self.clone(), joined.pinned, Some(frame)).await;
        }
        self.entry.before_transaction(0)?;
        for attempt in 0..2 {
            let result = Transaction::new(self.clone(), super::transaction::share(self.acquire().await?), None).await;
            match result {
                Err(error) if attempt == 0 && super::is_lost_connection(&error) => self.disconnect(),
                result => return result,
            }
        }
        unreachable!("the second begin attempt always returns")
    }

    /// Run an async closure on one writer transaction. Success commits, and errors roll back. Nothing retries.
    /// Queries on this connection without `tx` join the transaction while the closure runs. Inside a
    /// pending transaction of this connection, the closure runs in a savepoint.
    ///
    /// ```no_run
    /// # #[cfg(feature = "database-sqlite")]
    /// # async fn example(connection: laravel::db::Connection<laravel::db::sqlx::Sqlite>) -> laravel::Result<()> {
    /// connection.transaction(async |tx| {
    ///     tx.query("UPDATE accounts SET balance = balance - ? WHERE id = ?")
    ///         .bind(25_i64).bind(1_i64).update().await?;
    ///     tx.query("UPDATE accounts SET balance = balance + ? WHERE id = ?")
    ///         .bind(25_i64).bind(2_i64).update().await?;
    ///     Ok(())
    /// }).await?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    /// Returns begin, callback, commit or rollback failures. Dropping a canceled callback queues rollback.
    pub async fn transaction<T, F>(&self, callback: F) -> Result<T>
    where
        F: AsyncFnOnce(&mut Transaction<'_, DB>) -> Result<T>,
    {
        super::transaction::run_once(self.begin(), callback).await
    }

    /// Retry the complete transaction after a database deadlock, serialization failure or SQLite busy error.
    /// `attempts` counts the initial attempt and must be positive. The method also works inside another
    /// connection's transaction closure, because this transaction commits independently of that one.
    /// Inside a pending transaction of this connection, the closure runs once in a savepoint, because a
    /// deadlock aborts the whole transaction, so only the outermost transaction can retry.
    /// Each failed attempt rolls back and discards callbacks before another attempt begins, and each
    /// attempt calls a fresh clone of the closure. The next attempt begins straight away, without a backoff.
    ///
    /// These errors retry: PostgreSQL serialization failures and deadlocks (`40001` and `40P01`), MySQL
    /// and MariaDB deadlocks and lock wait timeouts (`1213` and `1205`), and SQLite's `BUSY` and `LOCKED`
    /// errors. Constraint violations and the closure's own errors don't.
    ///
    /// ```no_run
    /// # #[cfg(feature = "database-sqlite")]
    /// # async fn example(connection: laravel::db::Connection<laravel::db::sqlx::Sqlite>) -> laravel::Result<()> {
    /// connection.transaction_with_attempts(3, async |tx| {
    ///     tx.query("UPDATE accounts SET balance = balance + 1 WHERE id = ?").bind(1_i64).update().await?;
    ///     Ok(())
    /// }).await?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    /// Returns non-retryable errors, exhaustion, or rollback failures. The method never retries confirmed
    /// commits with callback failures, or lost-connection errors. External side effects must be retry-safe.
    pub async fn transaction_with_attempts<T, F>(&self, attempts: u32, callback: F) -> Result<T>
    where
        F: AsyncFnOnce(&mut Transaction<'_, DB>) -> Result<T> + Clone,
    {
        let (attempts, retryable) = self.retry_policy(attempts);
        super::transaction::run(attempts, || self.begin(), callback, retryable).await
    }

    /// Force reads onto the writer for this logical connection in the current scope.
    /// Passing `false` removes this override, but sticky state and active transactions still take precedence.
    ///
    /// # Panics
    /// Panics outside application context. Use a query's `use_write_connection` outside a scope.
    #[track_caller]
    pub fn use_write_connection_when_reading(&self, value: bool) -> &Self {
        let state = crate::context::Context::expect("db::Connection::use_write_connection_when_reading")
            .database_routing(self.entry.id);
        state.force_write.store(value, Ordering::Release);
        self
    }

    /// Whether a write has marked this logical connection modified in the current scope.
    /// Returns `false` outside application context.
    #[must_use]
    pub fn has_modified_records(&self) -> bool {
        self.entry
            .routing()
            .is_some_and(|state| state.modified.load(Ordering::Acquire))
    }

    /// Set the current scope's modification state, for native `SQLx` writes or explicitly clearing sticky state.
    ///
    /// # Panics
    /// Panics outside application context.
    #[track_caller]
    pub fn set_record_modification_state(&self, value: bool) {
        let state = crate::context::Context::expect("db::Connection::set_record_modification_state")
            .database_routing(self.entry.id);
        state.modified.store(value, Ordering::Release);
    }

    /// Retire both pools immediately. Future operations through any clone reconnect lazily.
    /// Checked-out connections and transactions may finish. The scope keeps its routing state.
    pub fn disconnect(&self) {
        self.entry.disconnect();
    }

    /// Close both pools and await checked-out connections without initializing unused pools.
    /// All clones stay closed until `disconnect` refreshes their pools.
    pub async fn close(&self) {
        self.entry.pools().close().await;
    }

    /// Prepare raw SQL with positional bindings. The terminal method chooses routing when it executes.
    /// Dynamic SQL requires `SQLx`'s `AssertSqlSafe` after auditing it for injection vulnerabilities.
    #[track_caller]
    pub fn query(&self, sql: impl sqlx::SqlSafeStr) -> Query<'static, DB> {
        Query::new(Source::Connection(self.clone()), sql)
    }

    /// Return the writer server's version string. Each call runs a managed query on the writer.
    ///
    /// # Errors
    /// Fails on acquisition, execution or version decoding errors.
    pub async fn server_version(&self) -> Result<String>
    where
        for<'s> &'s mut DB::Connection: sqlx::Executor<'s, Database = DB>,
        DB::Arguments: sqlx::IntoArguments<DB>,
        String: for<'r> sqlx::Decode<'r, DB> + sqlx::Type<DB>,
        usize: sqlx::ColumnIndex<DB::Row>,
    {
        let sql = match DB::DRIVER {
            Driver::Sqlite => "SELECT sqlite_version()",
            Driver::Postgres | Driver::MySql | Driver::MariaDb => "SELECT version()",
        };
        self.query(sql)
            .use_write_connection()
            .scalar()
            .await?
            .ok_or_else(|| crate::abort_with(500, "database server returned no version"))
    }
}

impl<DB: Backend> Clone for Connection<DB> {
    fn clone(&self) -> Self {
        Self {
            entry: Arc::clone(&self.entry),
            outside_transaction: self.outside_transaction,
            backend: std::marker::PhantomData,
        }
    }
}

impl<DB: Backend> fmt::Debug for Connection<DB> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Connection")
            .field("name", &self.entry.name)
            .field("backend", &DB::NAME)
            .finish()
    }
}

impl<DB: Backend> Connection<DB> {
    /// Begin a transaction on its own writer connection with foreign key checks off. Returns the
    /// checks to restore once the transaction ends, or `None` when they were off. Inside a pending
    /// transaction of this connection, checks can't change, so this begins a savepoint and returns
    /// `None`.
    #[cfg(any(feature = "database-mysql", feature = "database-sqlite"))]
    pub(super) async fn begin_without_foreign_keys(
        &self,
    ) -> Result<(Transaction<'static, DB>, Option<super::transaction::ForeignKeysOff<DB>>)>
    where
        DB: super::transaction::ForeignKeyChecks,
    {
        if self.joined(None)?.is_some() {
            return Ok((self.begin().await?, None));
        }
        self.entry.before_transaction(0)?;
        let pinned = super::transaction::share(self.acquire().await?);
        let off = super::transaction::ForeignKeysOff::turn_off(&pinned).await?;
        Ok((Transaction::new(self.clone(), pinned, None).await?, off))
    }
}
