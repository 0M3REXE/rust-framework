use std::fmt;
use std::marker::PhantomData;
use std::panic::Location;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use futures_util::TryStreamExt;
use futures_util::future::BoxFuture;
use futures_util::stream::BoxStream;
use sqlx::error::BoxDynError;
use sqlx::pool::PoolConnection;
use sqlx::{
    Arguments, AssertSqlSafe, Column, ColumnIndex, Decode, Either, Encode, Execute, Executor, Row, Type, ValueRef,
};
use tracing::Instrument;

use crate::Result;

use super::routing::RoutingState;
use super::transaction::{Holder, Locked, Pinned};
use super::{Backend, Binding, Connection, Driver, Entry, QueryInfo};

pub(super) enum Source<'c, DB: Backend> {
    Connection(Connection<DB>),
    Transaction {
        pinned: Pinned<DB>,
        entry: Arc<Entry>,
        /// Whether the query joined the transaction instead of going through `tx`.
        joined: bool,
        parent: PhantomData<&'c mut ()>,
    },
}

enum Session<DB: Backend> {
    Pooled(PoolConnection<DB>),
    Transaction(Locked<DB>),
}

enum CursorExecution<DB: Backend> {
    Streaming(Session<DB>),
    Declared(Declared<DB>),
}

impl<DB: Backend> Session<DB> {
    /// Run one statement and locate its error. In a transaction, the statement counts as running until it
    /// returns, and its error is recorded against the transaction.
    async fn run<T>(
        &mut self,
        info: &QueryInfo,
        query: sqlx::query::Query<'static, DB, DB::Arguments>,
        execute: &(
             impl for<'s> Fn(
            &'s mut DB::Connection,
            sqlx::query::Query<'static, DB, DB::Arguments>,
        ) -> BoxFuture<'s, sqlx::Result<T>>
             + Sync
         ),
    ) -> Result<T> {
        match self {
            Self::Pooled(connection) => execute(connection, query)
                .await
                .map_err(|error| pooled_error::<DB>(info, error)),
            Self::Transaction(locked) => locked.run(info, move |connection| execute(connection, query)).await,
        }
    }
}

impl<DB: Backend> Source<'_, DB> {
    fn entry(&self) -> Arc<Entry> {
        match self {
            Self::Connection(connection) => Arc::clone(&connection.entry),
            Self::Transaction { entry, .. } => Arc::clone(entry),
        }
    }

    /// A connection's query joins the transaction this task has open on the connection, if any.
    fn resolve(&mut self, sql: &str) -> Result<()> {
        if let Self::Connection(connection) = self
            && let Some(joined) = connection.joined(Some(sql))?
        {
            let entry = Arc::clone(&connection.entry);
            *self = Self::Transaction {
                pinned: joined.pinned,
                entry,
                joined: true,
                parent: PhantomData,
            };
        }
        Ok(())
    }

    const fn joined(&self) -> bool {
        matches!(self, Self::Transaction { joined: true, .. })
    }

    async fn acquire(self, read: bool, force_write: bool) -> Result<(Session<DB>, Option<Arc<RoutingState>>)> {
        match self {
            Self::Connection(connection) => {
                let state = connection.entry.routing();
                let physical = if read {
                    connection.acquire_read(state.as_deref(), force_write).await?
                } else {
                    connection.acquire().await?
                };
                Ok((Session::Pooled(physical), state))
            }
            Self::Transaction { pinned, entry, .. } => {
                Ok((Session::Transaction(pinned.lock().await?), entry.routing()))
            }
        }
    }
}

/// A raw SQL query bound to a logical connection or a borrowed writer transaction.
#[must_use = "a query does nothing until it is executed"]
pub struct Query<'c, DB: Backend> {
    source: Source<'c, DB>,
    sql: sqlx::SqlStr,
    /// The bound values, or the first binding error, which running the query returns.
    arguments: std::result::Result<DB::Arguments, BoxDynError>,
    force_write: bool,
    bindings: Vec<Binding>,
    replay: bool,
    location: &'static Location<'static>,
}

impl<DB: Backend> fmt::Debug for Query<'_, DB> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Query")
            .field("connection", &self.source.entry().name)
            .field("driver", &DB::DRIVER)
            .field("sql", &self.sql.as_str())
            .field("bindings", &self.bindings)
            .field("force_write", &self.force_write)
            .field("replay", &self.replay)
            .finish_non_exhaustive()
    }
}

impl<'c, DB: Backend> Query<'c, DB> {
    #[track_caller]
    pub(super) fn new(source: Source<'c, DB>, sql: impl sqlx::SqlSafeStr) -> Self {
        Self {
            source,
            sql: sql.into_sql_str(),
            arguments: Ok(DB::Arguments::default()),
            force_write: false,
            bindings: Vec::new(),
            replay: false,
            location: Location::caller(),
        }
    }

    /// Bind a value using `SQLx`'s native encoders. Never interpolate user input into SQL.
    pub fn bind<'t, T: Encode<'t, DB> + Type<DB>>(self, value: T) -> Self {
        self.push(value, None)
    }

    fn push<'t, T: Encode<'t, DB> + Type<DB>>(mut self, value: T, shown: Option<String>) -> Self {
        self.bindings.push(Binding {
            type_name: std::any::type_name::<T>(),
            value: shown,
        });
        if let Ok(arguments) = &mut self.arguments
            && let Err(error) = arguments.add(value)
        {
            let number = self.bindings.len();
            self.arguments = Err(format!("Encoding argument ${number} failed: {error}").into());
        }
        self
    }

    #[doc(hidden)]
    pub fn __bind_template<'t, T: Encode<'t, DB> + Type<DB>>(self, sql: &mut String, value: T) -> Self {
        use std::fmt::Write;

        match DB::DRIVER {
            Driver::Postgres => write!(sql, "${}", self.bindings.len() + 1).expect("writing to a String cannot fail"),
            Driver::MySql | Driver::MariaDb | Driver::Sqlite => sql.push('?'),
        }

        self.bind(value)
    }

    #[doc(hidden)]
    pub fn __finish_template(mut self, sql: impl sqlx::SqlSafeStr, empty_list: bool) -> Self {
        self.sql = sql.into_sql_str();
        if empty_list {
            self.arguments = Err("SQL expansion requires at least one value or row".into());
        }
        self
    }

    /// Report this query's diagnostics and errors at `location`, for a query the framework builds for the application.
    pub(crate) const fn at(mut self, location: &'static Location<'static>) -> Self {
        self.location = location;
        self
    }

    pub(crate) const fn location(&self) -> &'static Location<'static> {
        self.location
    }

    /// Explicitly disclose a binding's Debug representation in diagnostics. Never use this for secrets.
    pub fn bind_visible<'t, T: Encode<'t, DB> + Type<DB> + std::fmt::Debug>(self, value: T) -> Self {
        let shown = format!("{value:?}");
        self.push(value, Some(shown))
    }

    /// Replay this complete non-streaming query once after a classified lost connection.
    /// Use this only for idempotent operations. A disconnected server may already have applied the first attempt.
    /// Transactions and cursors never replay, even when this option is requested.
    pub const fn retry_on_lost_connection(mut self) -> Self {
        self.replay = true;
        self
    }

    /// Use the writer for this query's reads, including locking reads and `INSERT ... RETURNING`.
    /// Writes and transaction queries always use the writer regardless of this setting.
    pub const fn use_write_connection(mut self) -> Self {
        self.force_write = true;
        self
    }

    /// Resolve the transaction the query joins and run the before-query guards. Returns the query's
    /// diagnostics, its connection and its arguments, leaving `self.source` ready to acquire.
    fn start(&mut self, read: bool) -> Result<(QueryInfo, Arc<Entry>, DB::Arguments)> {
        let entry = self.source.entry();
        let mut info = QueryInfo {
            connection: entry.name.clone(),
            driver: DB::NAME,
            sql: self.sql.as_str().to_owned(),
            bindings: self.bindings.clone(),
            read,
            joined_transaction: false,
            elapsed: crate::time::ExactDuration::default(),
            location: self.location,
        };
        self.source.resolve(&info.sql).map_err(|error| info.locate(error))?;
        info.joined_transaction = self.source.joined();
        entry.before_query(&info)?;
        let arguments = std::mem::replace(&mut self.arguments, Ok(DB::Arguments::default()))
            .map_err(|error| info.error(sqlx::Error::Encode(error)))?;

        Ok((info, entry, arguments))
    }

    fn span(&self) -> tracing::Span {
        let system = match DB::DRIVER {
            Driver::Postgres => "postgresql",
            Driver::MySql | Driver::MariaDb if self.source.entry().config.source.is_mariadb() => "mariadb",
            Driver::MySql | Driver::MariaDb => "mysql",
            Driver::Sqlite => "sqlite",
        };
        let span = tracing::debug_span!(
            target: crate::foundation::logging::DB_TARGET,
            "db_query",
            otel.name = system,
            otel.kind = "client",
            db.system.name = system,
            db.operation.name = tracing::field::Empty,
            db.query.text = self.sql.as_str(),
        );

        let operation = self.sql.as_str().split_whitespace().next();
        if !span.is_disabled()
            && let Some(operation) = operation.filter(|word| word.chars().all(|c| c.is_ascii_alphabetic()))
        {
            let operation = operation.to_ascii_uppercase();
            span.record("otel.name", operation.as_str());
            span.record("db.operation.name", operation.as_str());
        }

        span
    }
}

/// How a query uses its connection: reading, or writing and marking records modified before it
/// runs, or after it succeeds when the result shows a change.
enum Access<T> {
    Read,
    Write,
    WriteIf(fn(&T) -> bool),
}

/// One native completion group, including empty groups and affected-only completions.
#[non_exhaustive]
pub struct ResultSet<DB: Backend> {
    /// Rows preceding this completion.
    pub rows: Vec<DB::Row>,
    /// Native completion metadata, including affected rows and driver-specific insert IDs.
    pub result: DB::QueryResult,
}

impl<DB: Backend> fmt::Debug for ResultSet<DB>
where
    DB::Row: fmt::Debug,
    DB::QueryResult: fmt::Debug,
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResultSet")
            .field("rows", &self.rows)
            .field("result", &self.result)
            .finish()
    }
}

impl<'c, DB: Backend> Query<'c, DB>
where
    for<'s> &'s mut DB::Connection: Executor<'s, Database = DB>,
    DB::Arguments: sqlx::IntoArguments<DB>,
{
    /// Fetch all rows using the reader unless this scope or query requires the writer.
    /// This method does not mark records modified, even for SQL with side effects.
    ///
    /// # Errors
    /// Fails on connection, binding, or SQL execution errors.
    pub async fn select(self) -> Result<Vec<DB::Row>> {
        self.run(Access::Read, |connection, query| Box::pin(query.fetch_all(connection)))
            .await
    }

    /// Fetch an optional row using the same routing as `select`.
    ///
    /// # Errors
    /// Fails on connection, binding, or SQL execution errors.
    pub async fn select_one(self) -> Result<Option<DB::Row>> {
        self.run(Access::Read, |connection, query| {
            Box::pin(query.fetch_optional(connection))
        })
        .await
    }

    /// Fetch the first row's only column, or `None` for no rows. SQL NULL requires an optional value type.
    ///
    /// ```no_run
    /// # #[cfg(feature = "database-sqlite")]
    /// # async fn example(connection: laravel::db::Connection<laravel::db::sqlx::Sqlite>) -> laravel::Result<()> {
    /// let count = connection.query("SELECT COUNT(*) FROM users").scalar::<i64>().await?.unwrap_or(0);
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    /// Fails on execution or decoding errors, or when the first row contains more than one column.
    pub async fn scalar<T>(self) -> Result<Option<T>>
    where
        T: for<'r> Decode<'r, DB> + Type<DB>,
        usize: ColumnIndex<DB::Row>,
    {
        self.select_one()
            .await?
            .map(|row| {
                if row.columns().len() != 1 {
                    return Err(crate::abort_with(
                        500,
                        "a scalar database query must return exactly one column",
                    ));
                }
                row.try_get(0).map_err(Into::into)
            })
            .transpose()
    }

    /// Collect every native result completion from a prepared query, including stored procedure calls.
    /// The result keeps empty result sets, affected-only groups and a procedure's final completion.
    /// Use `use_write_connection` for calls with side effects. This read does not mark records modified.
    ///
    /// # Errors
    /// Fails on acquisition, binding or query execution errors.
    pub async fn select_result_sets(self) -> Result<Vec<ResultSet<DB>>> {
        self.run(Access::Read, |connection, query| {
            Box::pin(collect_sets(connection.fetch_many(query)))
        })
        .await
    }

    /// Collect native result groups from unprepared SQL, supporting batches where the driver permits them.
    /// The method rejects bindings. Routing and modification semantics match `select_result_sets`.
    ///
    /// # Errors
    /// Fails on bindings, acquisition or execution errors.
    pub async fn unprepared_result_sets(self) -> Result<Vec<ResultSet<DB>>> {
        if !self.bindings.is_empty() {
            return Err(crate::abort_with(
                500,
                "unprepared database statements don't accept bindings",
            ));
        }
        self.run(Access::Read, |connection, query| {
            Box::pin(collect_sets(sqlx::raw_sql(query.sql()).fetch_many(connection)))
        })
        .await
    }

    /// Execute on the writer and return the native result. The method marks records modified before
    /// execution, so zero-row statements and execution failures after acquisition count too.
    ///
    /// # Errors
    /// Fails on connection, binding, or SQL execution errors.
    pub async fn statement(self) -> Result<DB::QueryResult> {
        self.run(Access::Write, |connection, query| Box::pin(query.execute(connection)))
            .await
    }

    /// Execute unprepared SQL on the writer, including multiple statements where the backend permits them.
    /// The method rejects bindings. Successful execution marks records modified even when no rows are affected.
    ///
    /// # Errors
    /// Fails on bindings, connection, or SQL execution errors.
    pub async fn unprepared(self) -> Result<DB::QueryResult> {
        if !self.bindings.is_empty() {
            return Err(crate::abort_with(
                500,
                "unprepared database statements don't accept bindings",
            ));
        }
        self.run(Access::WriteIf(|_| true), |connection, query| {
            Box::pin(sqlx::raw_sql(query.sql()).execute(connection))
        })
        .await
    }

    /// Execute an insert with statement-style routing and modification bookkeeping.
    ///
    /// # Errors
    /// Fails on connection, binding, or SQL execution errors.
    pub async fn insert(self) -> Result<DB::QueryResult> {
        self.statement().await
    }

    /// Execute an insert on the writer and fetch its first returned row, or `None` for no rows.
    /// Supply the SQL's `RETURNING` clause explicitly on a backend that supports it.
    /// Modification bookkeeping matches [`Self::insert`], including failures and zero-row inserts.
    ///
    /// ```no_run
    /// # #[cfg(feature = "database-sqlite")]
    /// # async fn example(connection: laravel::db::Connection<laravel::db::sqlx::Sqlite>) -> laravel::Result<()> {
    /// let user = connection.query("INSERT INTO users (name) VALUES (?) RETURNING id, name")
    ///     .bind("Taylor").insert_returning().await?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    /// Fails on acquisition, binding or execution errors, including unsupported SQL syntax.
    pub async fn insert_returning(self) -> Result<Option<DB::Row>> {
        Ok(self.returning(true, 1).await?.into_iter().next())
    }

    /// Execute an insert and collect every returned row. Supply `RETURNING` explicitly.
    /// Routing and modification bookkeeping match [`Self::insert_returning`].
    ///
    /// # Errors
    /// Fails on acquisition, binding or execution errors, including unsupported SQL syntax.
    pub async fn insert_returning_all(self) -> Result<Vec<DB::Row>> {
        self.returning(true, usize::MAX).await
    }

    /// Execute an update on the writer and return its first row, or `None`.
    /// Supply `RETURNING` explicitly. Only a positive native affected-row count marks records modified.
    /// The method consumes all results before returning and discards additional rows.
    ///
    /// # Errors
    /// Fails on acquisition, binding or execution errors, including unsupported SQL syntax.
    pub async fn update_returning(self) -> Result<Option<DB::Row>> {
        Ok(self.returning(false, 1).await?.into_iter().next())
    }

    /// Execute an update and collect every returned row, with [`Self::update_returning`] bookkeeping.
    ///
    /// # Errors
    /// Fails on acquisition, binding or execution errors, including unsupported SQL syntax.
    pub async fn update_returning_all(self) -> Result<Vec<DB::Row>> {
        self.returning(false, usize::MAX).await
    }

    /// Execute a delete and return its first row, with [`Self::update_returning`] bookkeeping.
    ///
    /// # Errors
    /// Fails on acquisition, binding or execution errors, including unsupported SQL syntax.
    pub async fn delete_returning(self) -> Result<Option<DB::Row>> {
        self.update_returning().await
    }

    /// Execute a delete and collect every returned row, with [`Self::update_returning`] bookkeeping.
    ///
    /// # Errors
    /// Fails on acquisition, binding or execution errors, including unsupported SQL syntax.
    pub async fn delete_returning_all(self) -> Result<Vec<DB::Row>> {
        self.update_returning_all().await
    }

    async fn returning(self, insert: bool, limit: usize) -> Result<Vec<DB::Row>> {
        let access = if insert {
            Access::Write
        } else {
            Access::WriteIf(|(_, modified)| *modified)
        };
        self.run(access, move |connection, query| {
            Box::pin(async move {
                let mut stream = connection.fetch_many(query);
                let mut rows = Vec::new();
                let mut modified = false;
                while let Some(result) = stream.try_next().await? {
                    match result {
                        Either::Left(result) => modified |= DB::rows_affected(&result) > 0,
                        Either::Right(row) if rows.len() < limit => rows.push(row),
                        Either::Right(_) => {}
                    }
                }
                Ok((rows, modified))
            })
        })
        .await
        .map(|(rows, _)| rows)
    }

    /// Execute an insert on the writer and return its first generated integer ID.
    /// PostgreSQL and SQLite require an explicit `RETURNING` clause with exactly one integer column.
    /// MySQL uses native auto-increment metadata instead, without a `RETURNING` clause.
    /// `None` means no returned row, or no MySQL generated ID. This method does not rewrite SQL.
    /// Use [`Self::insert_returning`] for UUIDs, other key types or multiple returned columns.
    /// Modification bookkeeping matches [`Self::insert`].
    ///
    /// ```no_run
    /// # #[cfg(feature = "database-sqlite")]
    /// # async fn example(connection: laravel::db::Connection<laravel::db::sqlx::Sqlite>) -> laravel::Result<()> {
    /// let id = connection.query("INSERT INTO users (name) VALUES (?) RETURNING id")
    ///     .bind("Taylor").insert_returning_id().await?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    /// Fails on execution or decoding errors, multiple returned columns, or MySQL IDs above `i64::MAX`.
    pub async fn insert_returning_id(self) -> Result<Option<i64>>
    where
        i64: for<'r> Decode<'r, DB> + Type<DB>,
        i32: for<'r> Decode<'r, DB> + Type<DB>,
        i16: for<'r> Decode<'r, DB> + Type<DB>,
        usize: ColumnIndex<DB::Row>,
    {
        if DB::INSERT_ID_FROM_RESULT {
            return DB::last_insert_id(&self.insert().await?);
        }

        self.insert_returning()
            .await?
            .map(|row| {
                if row.columns().len() != 1 {
                    return Err(crate::abort_with(
                        500,
                        "an insert returning ID must return exactly one column",
                    ));
                }
                if row.try_get_raw(0)?.is_null() {
                    return Err(sqlx::Error::ColumnDecode {
                        index: "0".into(),
                        source: sqlx::error::UnexpectedNullError.into(),
                    }
                    .into());
                }
                let type_info = row.columns()[0].type_info();
                if <i64 as Type<DB>>::compatible(type_info) {
                    row.try_get::<i64, _>(0).map_err(Into::into)
                } else if <i32 as Type<DB>>::compatible(type_info) {
                    row.try_get::<i32, _>(0).map(i64::from).map_err(Into::into)
                } else {
                    row.try_get::<i16, _>(0).map(i64::from).map_err(Into::into)
                }
            })
            .transpose()
    }

    /// Execute on the writer, returning affected rows. Only a positive count marks records modified.
    ///
    /// # Errors
    /// Fails on connection, binding, or SQL execution errors.
    pub async fn update(self) -> Result<u64> {
        self.run(Access::WriteIf(|count| *count > 0), |connection, query| {
            Box::pin(async move { query.execute(connection).await.map(|result| DB::rows_affected(&result)) })
        })
        .await
    }

    /// Execute a delete with affected-row-style routing and modification bookkeeping.
    ///
    /// # Errors
    /// Fails on connection, binding, or SQL execution errors.
    pub async fn delete(self) -> Result<u64> {
        self.update().await
    }

    async fn run<T: Send>(
        self,
        access: Access<T>,
        execute: impl for<'s> Fn(
            &'s mut DB::Connection,
            sqlx::query::Query<'static, DB, DB::Arguments>,
        ) -> BoxFuture<'s, sqlx::Result<T>>
        + Send
        + Sync,
    ) -> Result<T> {
        let span = self.span();
        // A type-erased future keeps SQLx's deep connection types out of every caller's future type...
        // Otherwise rustc's layout and `Send` checks walk them and can overflow their depth limit...
        let query: BoxFuture<'_, Result<T>> = Box::pin(self.run_query(access, execute).instrument(span));
        query.await
    }

    async fn run_query<T: Send>(
        mut self,
        access: Access<T>,
        execute: impl for<'s> Fn(
            &'s mut DB::Connection,
            sqlx::query::Query<'static, DB, DB::Arguments>,
        ) -> BoxFuture<'s, sqlx::Result<T>>
        + Send
        + Sync,
    ) -> Result<T> {
        let read = matches!(access, Access::Read);
        let (mut info, entry, arguments) = self.start(read)?;
        let sql = self.sql;
        let pooled = match &self.source {
            Source::Connection(connection) => Some(connection.clone()),
            Source::Transaction { .. } => None,
        };
        let retry_arguments = self.replay.then(|| arguments.clone());

        let (mut session, state) = self
            .source
            .acquire(read, self.force_write)
            .await
            .map_err(|error| info.locate(error))?;
        if matches!(access, Access::Write)
            && let Some(state) = &state
        {
            state.mark_modified(true);
        }

        let started = Instant::now();
        let result = session
            .run(&info, sqlx::query_with(sql.clone(), arguments), &execute)
            .await;
        info.elapsed = started.elapsed().into();
        drop(session);

        let result = match result {
            // Fresh connections let the next query reach the new primary after a failover, even without a replay...
            Err(error) if pooled.is_some() && super::is_lost_connection(&error) => {
                let connection = pooled.expect("only pooled queries enter this branch");
                connection.disconnect();
                let Some(retry_arguments) = retry_arguments else {
                    return Err(error);
                };
                let (mut session, _) = Source::Connection(connection)
                    .acquire(read, self.force_write)
                    .await
                    .map_err(|error| info.locate(error))?;
                let started = Instant::now();
                let retry = sqlx::query_with(sql, retry_arguments);
                let result = session.run(&info, retry, &execute).await;
                info.elapsed += started.elapsed();
                result
            }
            result => result,
        };

        let value = result?;
        if let Access::WriteIf(modified) = access
            && let Some(state) = state
        {
            state.mark_modified(modified(&value));
        }
        entry.record_query(&info);

        Ok(value)
    }

    /// Stream rows to an async callback sequentially, without collecting the complete result.
    /// Outside a transaction, the query keeps its pool connection checked out while callbacks run, and
    /// releases it on completion, error or cancellation. Inside a transaction on PostgreSQL, the callback
    /// can run other queries in the transaction. [`Self::cursor`] describes how each database reads the
    /// rows there. Routing and replay behavior match [`Self::cursor`].
    ///
    /// ```no_run
    /// # #[cfg(feature = "database-sqlite")]
    /// # async fn example(connection: laravel::db::Connection<laravel::db::sqlx::Sqlite>) -> laravel::Result<()> {
    /// use laravel::db::sqlx::Row;
    /// connection.query("SELECT email FROM users").each(|row| async move {
    ///     let email: String = row.try_get("email")?;
    ///     println!("{email}");
    ///     Ok(())
    /// }).await?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    /// Stops at the first acquisition, binding, query or callback error and returns it.
    pub async fn each<F, Fut>(self, mut callback: F) -> Result<()>
    where
        F: FnMut(DB::Row) -> Fut,
        Fut: Future<Output = Result<()>>,
    {
        let mut cursor = self.cursor();
        while let Some(row) = cursor.try_next().await? {
            callback(row).await?;
        }

        Ok(())
    }

    /// Stream rows incrementally. Polling restores the creating application context and tracing span.
    /// Cursors never replay SQL. The cursor records the query at its first rows or empty completion,
    /// so consumer delays do not count. The stream yields an error once and then ends.
    ///
    /// Outside a transaction, the cursor keeps one pooled connection until exhaustion or drop. Inside a
    /// transaction, it uses the transaction's connection:
    ///
    /// - PostgreSQL declares a server-side cursor and fetches 1000 rows at a time, leaving the
    ///   connection free for other queries in the transaction between batches. The cursor reads the
    ///   data as it was when the cursor opened, so it doesn't see later writes.
    /// - MySQL, SQLite, and PostgreSQL statements that can't have a cursor, such as ones that write,
    ///   hold the connection until the cursor finishes or is dropped. Other queries in the transaction
    ///   fail meanwhile, including ones from an [`each`](Self::each) callback. Read the rows with
    ///   [`select`](Self::select) first, or page by key, such as `WHERE id > ? ORDER BY id LIMIT 1000`.
    pub fn cursor(self) -> BoxStream<'c, Result<DB::Row>> {
        let context = crate::context::Context::current();
        let span = self.span();
        let stream = async_stream::try_stream! {
            let mut query = self;
            let (mut info, entry, arguments) = query.start(true)?;

            let execution = match query.source {
                Source::Transaction { pinned, .. } => {
                    let mut locked = pinned.lock().await.map_err(|error| info.locate(error))?;
                    let declared = if matches!(DB::DRIVER, Driver::Postgres) {
                        declare(&mut locked, &info.sql, arguments.clone(), &info).await?
                    } else {
                        None
                    };
                    match declared {
                        Some(name) => CursorExecution::Declared(Declared { name, pinned, open: true }),
                        None => CursorExecution::Streaming(Session::Transaction(locked)),
                    }
                }
                source => CursorExecution::Streaming(
                    source.acquire(true, query.force_write).await.map_err(|error| info.locate(error))?.0
                ),
            };

            let started = Instant::now();
            let mut session = match execution {
                CursorExecution::Streaming(session) => session,
                CursorExecution::Declared(mut cursor) => {
                    let fetch = format!("FETCH {CURSOR_BATCH} FROM {}", cursor.name);
                    let mut observed = false;
                    loop {
                        let rows = cursor.run(&info, |connection| {
                            Box::pin(sqlx::query(AssertSqlSafe(fetch.clone())).persistent(false).fetch_all(connection))
                        }).await?;
                        if !observed {
                            info.elapsed = started.elapsed().into();
                            entry.record_query(&info);
                            observed = true;
                        }
                        let last = rows.len() < CURSOR_BATCH;
                        for row in rows {
                            yield row;
                        }
                        if last {
                            break;
                        }
                    }
                    let close = format!("CLOSE {}", cursor.name);
                    cursor.run(&info, |connection| {
                        Box::pin(sqlx::query(AssertSqlSafe(close.clone())).persistent(false).execute(connection))
                    }).await?;
                    cursor.open = false;
                    return;
                }
            };

            // Other queries in the transaction fail while this cursor holds its connection, instead of
            // waiting for it forever, such as from an `each` callback.
            let _hold = match &session {
                Session::Transaction(locked) => Some(locked.pinned().hold(Holder::Cursor)),
                Session::Pooled(_) => None,
            };
            let (connection, mut state) = match &mut session {
                Session::Pooled(connection) => (&mut **connection, None),
                Session::Transaction(locked) => {
                    let (connection, state) = locked.statement(info.location);
                    (connection, Some(state))
                }
            };
            let mut observed = false;
            let mut rows = sqlx::query_with(query.sql, arguments).fetch(connection);
            let error = loop {
                match rows.try_next().await {
                    Ok(row) => {
                        if !observed {
                            if let Some(state) = state.take() {
                                state.answered();
                            }
                            info.elapsed = started.elapsed().into();
                            entry.record_query(&info);
                            observed = true;
                        }
                        match row {
                            Some(row) => yield row,
                            None => break None,
                        }
                    }
                    Err(error) => break Some(error),
                }
            };
            drop(rows);
            if let Some(state) = state {
                state.answered();
            }

            if let Some(error) = error {
                info.elapsed = started.elapsed().into();
                match &mut session {
                    Session::Pooled(_) => Err(pooled_error::<DB>(&info, error))?,
                    Session::Transaction(locked) => locked.finish::<()>(Err(error), &info)?,
                }
            }
        };

        let mut stream = Box::pin(stream);
        Box::pin(futures_util::stream::poll_fn(move |cx| {
            let _entered = span.enter();
            match &context {
                Some(context) => context
                    .clone()
                    .sync_scope(|| futures_util::Stream::poll_next(stream.as_mut(), cx)),
                None => futures_util::Stream::poll_next(stream.as_mut(), cx),
            }
        }))
    }
}

/// Locate a pooled query's error. A SQLite busy error says which writer the query likely waited for,
/// because SQLite's own message names only the lock.
fn pooled_error<DB: Backend>(info: &QueryInfo, error: sqlx::Error) -> crate::Error {
    let in_transaction = super::callbacks::current().is_some();
    explain_busy::<DB>(info.error(error), Waiting::Pooled { in_transaction })
}

/// What a statement that SQLite reported busy was waiting on.
#[derive(Clone, Copy)]
pub(super) enum Waiting {
    /// A statement on a pooled connection, while this task does or doesn't run a transaction's closure.
    Pooled { in_transaction: bool },
    /// A statement in a transaction, which waits only for other connections.
    Transaction,
}

/// Put SQLite's busy errors in words, because SQLite's own message names only the lock.
pub(super) fn explain_busy<DB: Backend>(error: crate::Error, waiting: Waiting) -> crate::Error {
    if !matches!(DB::DRIVER, Driver::Sqlite) || !DB::retryable(&error) {
        return error;
    }
    // SQLITE_BUSY_SNAPSHOT: SQLite fails it at once, without waiting for the busy timeout...
    let snapshot = error
        .downcast_ref::<sqlx::Error>()
        .and_then(sqlx::Error::as_database_error)
        .and_then(sqlx::error::DatabaseError::code)
        .is_some_and(|code| code == "517");
    let message = match waiting {
        _ if snapshot => {
            "another connection wrote to the SQLite database after this transaction read it, so this transaction \
             can't write. Retry the transaction, such as with `transaction_with_attempts`"
        }
        Waiting::Pooled { in_transaction: true } => {
            "the SQLite database is locked by another write. This task has a transaction open, and SQLite allows \
             one writer, so once that transaction has written, a write on another connection to the same database \
             waits for it until the busy timeout. Run the write in the transaction, or after it"
        }
        Waiting::Pooled { in_transaction: false } => {
            "the SQLite database is locked by another connection's write, and the busy timeout passed. If this task \
             began a transaction with `begin` and has written in it, run this query inside `tx.scope` or through \
             `tx`, because a query beside the transaction waits for it"
        }
        Waiting::Transaction => {
            "the SQLite database is locked by another connection's write, and the busy timeout passed, so this \
             transaction couldn't write"
        }
    };
    error.context(message)
}

/// Rows a PostgreSQL server-side cursor fetches at a time inside a transaction.
const CURSOR_BATCH: usize = 1000;

/// Numbers server-side cursors, whose names must be unique within a transaction.
static CURSORS: AtomicU64 = AtomicU64::new(1);

/// Declare a PostgreSQL server-side cursor for `sql` in a transaction, first closing cursors dropped
/// since the last one. Returns `None` when PostgreSQL rejects the declaration, such as for a statement
/// that writes, so the caller reads the statement directly. A savepoint around the declaration keeps
/// that rejection from aborting the transaction. Declaring only plans the query, so reading it
/// afterwards doesn't run anything twice.
async fn declare<DB: Backend>(
    locked: &mut Locked<DB>,
    sql: &str,
    arguments: DB::Arguments,
    info: &QueryInfo,
) -> Result<Option<String>>
where
    for<'s> &'s mut DB::Connection: Executor<'s, Database = DB>,
    DB::Arguments: sqlx::IntoArguments<DB>,
{
    async fn statement<DB: Backend>(connection: &mut DB::Connection, sql: String) -> sqlx::Result<Option<DB::Row>>
    where
        for<'s> &'s mut DB::Connection: Executor<'s, Database = DB>,
        DB::Arguments: sqlx::IntoArguments<DB>,
    {
        sqlx::query(AssertSqlSafe(sql))
            .persistent(false)
            .fetch_optional(connection)
            .await
    }

    let unclosed = locked.pinned().take_unclosed_cursors();
    let name = format!("omega_cursor_{}", CURSORS.fetch_add(1, Ordering::Relaxed));
    let declare = format!("DECLARE {name} NO SCROLL CURSOR FOR {sql}");
    locked
        .run(info, move |connection| {
            Box::pin(async move {
                for name in unclosed {
                    let exists = format!("SELECT 1 FROM pg_cursors WHERE name = '{name}'");
                    if statement::<DB>(connection, exists).await?.is_some() {
                        statement::<DB>(connection, format!("CLOSE {name}")).await?;
                    }
                }
                statement::<DB>(connection, "SAVEPOINT omega_cursor".to_owned()).await?;
                let declared = sqlx::query_with(AssertSqlSafe(declare), arguments)
                    .persistent(false)
                    .execute(&mut *connection)
                    .await;
                match declared {
                    Ok(_) => {
                        statement::<DB>(connection, "RELEASE SAVEPOINT omega_cursor".to_owned()).await?;
                        Ok(Some(name))
                    }
                    Err(error) if error.as_database_error().is_some() => {
                        statement::<DB>(connection, "ROLLBACK TO SAVEPOINT omega_cursor".to_owned()).await?;
                        statement::<DB>(connection, "RELEASE SAVEPOINT omega_cursor".to_owned()).await?;
                        Ok(None)
                    }
                    Err(error) => Err(error),
                }
            })
        })
        .await
}

/// A PostgreSQL server-side cursor declared in a transaction. One dropped before it closes is closed
/// before the next cursor opens on the connection, and the transaction's end closes it otherwise.
struct Declared<DB: Backend> {
    name: String,
    pinned: Pinned<DB>,
    open: bool,
}

impl<DB: Backend> Declared<DB> {
    /// Run one of the cursor's own statements.
    async fn run<T>(
        &self,
        info: &QueryInfo,
        statement: impl for<'s> FnOnce(&'s mut DB::Connection) -> BoxFuture<'s, sqlx::Result<T>>,
    ) -> Result<T> {
        let mut locked = self
            .pinned
            .lock_for_cursor()
            .await
            .map_err(|error| info.locate(error))?;
        locked.run(info, statement).await
    }
}

impl<DB: Backend> Drop for Declared<DB> {
    fn drop(&mut self) {
        if self.open {
            self.pinned.abandon_cursor(std::mem::take(&mut self.name));
        }
    }
}

async fn collect_sets<DB: Backend>(
    mut stream: BoxStream<'_, sqlx::Result<Either<DB::QueryResult, DB::Row>>>,
) -> sqlx::Result<Vec<ResultSet<DB>>> {
    let mut sets = Vec::new();
    let mut rows = Vec::new();
    while let Some(item) = stream.try_next().await? {
        match item {
            Either::Right(row) => rows.push(row),
            Either::Left(result) => sets.push(ResultSet {
                rows: std::mem::take(&mut rows),
                result,
            }),
        }
    }
    Ok(sets)
}
