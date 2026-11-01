//! Running queries: retrieval, aggregates, streaming, and writes.

use std::panic::Location;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use futures_util::stream::BoxStream;

use super::compile::{Conflict, Sql, Statement, compile};
use super::expr::{Aggregate, Expr, ExprKind, IntoColumn, IntoExpr, Selection, Source, SourceKind, Values, col};
use super::{Builder, Select, Target};
use crate::Result;
use crate::db::sqlx::AssertSqlSafe;
use crate::db::{AnyConnection, AnyQuery, AnyRow, Decode, Driver, FromRow};

/// No row matched a query that needed one, such as [`Builder::sole`]. It responds with a 404.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, crate::exceptions::Status)]
#[error("no record matches the query")]
#[status(404)]
pub struct RecordNotFound;

/// Several rows matched a query that needed exactly one, such as [`Builder::sole`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, crate::exceptions::Status)]
#[error("several records match the query")]
#[status(500)]
pub struct MultipleRecordsFound;

/// A query's connection and the application's call site, captured before the first `.await`.
struct Execution {
    connection: AnyConnection,
    location: &'static Location<'static>,
    use_write_connection: bool,
}

impl Execution {
    fn query(&self, statement: Statement<'_>) -> AnyQuery<'static> {
        let sql = match compile(self.connection.driver(), statement) {
            Ok(sql) => sql,
            Err(error) => return AnyQuery::Failed(error.at(self.location)),
        };
        let mut query = self.connection.query(AssertSqlSafe(sql.text)).at(self.location);
        for value in sql.bindings {
            query = query.bind(value);
        }
        if self.use_write_connection {
            query = query.use_write_connection();
        }

        query
    }
}

impl Builder {
    /// Run the query and map every row with [`FromRow`].
    ///
    /// ```no_run
    /// # async fn example() -> laravel::Result<()> {
    /// use laravel::db::{self, col};
    ///
    /// #[derive(db::FromRow)]
    /// struct User { id: i64, name: String }
    ///
    /// let users: Vec<User> = db::table("users").filter(col("active").eq(true)).get().await?;
    /// let names: Vec<String> = db::table("users").select(["name"]).get().await?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    /// Fails when the connection can't be resolved, or on query or mapping errors.
    #[track_caller]
    pub fn get<T: FromRow>(&self) -> impl Future<Output = Result<Vec<T>>> + use<T> {
        let query = self.prepare(Statement::Select(&self.query));
        async move { query.select_as::<T>().await }
    }

    /// The first row, or `None` when no row matches.
    ///
    /// # Errors
    /// Fails when the connection can't be resolved, or on query or mapping errors.
    #[track_caller]
    pub fn first<T: FromRow>(&self) -> impl Future<Output = Result<Option<T>>> + use<T> {
        let query = self.prepare(Statement::Select(&self.limited(1)));
        async move { query.select_one_as::<T>().await }
    }

    /// The row whose `id` column equals `id`, or `None`.
    ///
    /// ```no_run
    /// # async fn example() -> laravel::Result<()> {
    /// # use laravel::db;
    /// # #[derive(db::FromRow)] struct User { id: i64 }
    /// let user: Option<User> = db::table("users").find(42).await?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    /// Fails when the connection can't be resolved, or on query or mapping errors.
    #[track_caller]
    pub fn find<T: FromRow + Send + 'static>(&self, id: impl IntoExpr) -> BoxFuture<'static, Result<Option<T>>> {
        let mut query = self.limited(1);
        query.filter.push(col("id").eq(id));
        let query = self.prepare(Statement::Select(&query));
        Box::pin(async move { query.select_one_as::<T>().await })
    }

    /// The only matching row.
    ///
    /// # Errors
    /// Fails with [`RecordNotFound`], a 404, when no row matches, and with [`MultipleRecordsFound`], a
    /// 500, when several rows match. Match them with `error.is::<db::RecordNotFound>()`.
    /// Also fails when the connection can't be resolved, or on query or mapping errors.
    #[track_caller]
    pub fn sole<T: FromRow>(&self) -> impl Future<Output = Result<T>> + use<T> {
        let location = Location::caller();
        let query = self.prepare(Statement::Select(&self.limited(2)));
        async move {
            let mut rows = query.select_as::<T>().await?;
            match (rows.pop(), rows.is_empty()) {
                (Some(row), true) => Ok(row),
                (None, _) => Err(crate::Error::from(RecordNotFound).at(location)),
                (Some(_), false) => Err(crate::Error::from(MultipleRecordsFound).at(location)),
            }
        }
    }

    /// The first row's value of one column, or `None` when no row matches or the value is NULL.
    ///
    /// ```no_run
    /// # async fn example() -> laravel::Result<()> {
    /// use laravel::db::{self, col};
    ///
    /// let email: Option<String> = db::table("users").filter(col("name").eq("Taylor")).value("email").await?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    /// Fails when the connection can't be resolved, or on query or decoding errors.
    #[track_caller]
    pub fn value<T: Decode + Send + 'static>(&self, column: impl IntoColumn) -> BoxFuture<'static, Result<Option<T>>> {
        let mut query = self.limited(1);
        query.columns = vec![Selection::from(column.into_column())];
        let query = self.prepare_one_column("value", &query);
        Box::pin(async move { Ok(query.scalar::<Option<T>>().await?.flatten()) })
    }

    /// One column of every row. Use `Option<T>` when the column can be NULL.
    ///
    /// ```no_run
    /// # async fn example() -> laravel::Result<()> {
    /// use laravel::db::{self, col};
    ///
    /// let titles: Vec<String> = db::table("posts").filter(col("featured").eq(true)).pluck("title").await?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    /// Fails when the connection can't be resolved, or on query or decoding errors.
    #[track_caller]
    pub fn pluck<T: Decode + Send + 'static>(&self, column: impl IntoColumn) -> BoxFuture<'static, Result<Vec<T>>> {
        let mut query = self.query.clone();
        query.columns = vec![Selection::from(column.into_column())];
        let query = self.prepare_one_column("pluck", &query);
        Box::pin(async move { query.select_as::<T>().await })
    }

    /// Whether any row matches.
    ///
    /// # Errors
    /// Fails when the connection can't be resolved, or on query errors.
    #[track_caller]
    pub fn exists(&self) -> impl Future<Output = Result<bool>> + use<> {
        let mut query = self.query.clone();
        query.order_by.clear();
        let query = self.prepare(Statement::Exists(&query));
        async move { Ok(query.scalar::<bool>().await?.unwrap_or(false)) }
    }

    /// The number of matching rows. With `distinct`, grouping, unions, a limit, or an offset, it
    /// counts the rows the query returns.
    ///
    /// # Errors
    /// Fails when the connection can't be resolved, or on query errors.
    #[track_caller]
    pub fn count(&self) -> impl Future<Output = Result<u64>> + use<> {
        let query = self.prepare(Statement::Select(&self.aggregate(Aggregate::Count, col("*"))));
        async move { Ok(query.scalar::<u64>().await?.unwrap_or(0)) }
    }

    /// The smallest value of a column, or `None` when no row matches.
    ///
    /// # Errors
    /// Fails when the connection can't be resolved, or on query or decoding errors.
    #[track_caller]
    pub fn min<T: Decode + Send + 'static>(&self, column: impl IntoColumn) -> BoxFuture<'static, Result<Option<T>>> {
        self.aggregate_value(Aggregate::Min, column.into_column())
    }

    /// The largest value of a column, or `None` when no row matches.
    ///
    /// # Errors
    /// Fails when the connection can't be resolved, or on query or decoding errors.
    #[track_caller]
    pub fn max<T: Decode + Send + 'static>(&self, column: impl IntoColumn) -> BoxFuture<'static, Result<Option<T>>> {
        self.aggregate_value(Aggregate::Max, column.into_column())
    }

    /// The sum of a column, or `None` when no row matches. The database's result type applies:
    /// PostgreSQL and MySQL sum integers as decimals, which decode into
    /// [`Decimal`](crate::numeric::Decimal), and SQLite sums them as integers.
    ///
    /// ```no_run
    /// # async fn example() -> laravel::Result<()> {
    /// use laravel::{db::{self, col}, numeric::Decimal};
    ///
    /// let revenue: Option<Decimal> = db::table("orders").filter(col("status").eq("paid")).sum("total").await?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    /// Fails when the connection can't be resolved, or on query or decoding errors.
    #[track_caller]
    pub fn sum<T: Decode + Send + 'static>(&self, column: impl IntoColumn) -> BoxFuture<'static, Result<Option<T>>> {
        self.aggregate_value(Aggregate::Sum, column.into_column())
    }

    /// The average of a column, or `None` when no row matches. PostgreSQL and MySQL average
    /// integers as decimals, and SQLite as floats.
    ///
    /// # Errors
    /// Fails when the connection can't be resolved, or on query or decoding errors.
    #[track_caller]
    pub fn avg<T: Decode + Send + 'static>(&self, column: impl IntoColumn) -> BoxFuture<'static, Result<Option<T>>> {
        self.aggregate_value(Aggregate::Avg, column.into_column())
    }

    #[track_caller]
    fn aggregate_value<T: Decode + Send + 'static>(
        &self,
        aggregate: Aggregate,
        expr: Expr,
    ) -> BoxFuture<'static, Result<Option<T>>> {
        let query = if self.query.group_by.is_empty() {
            self.prepare(Statement::Select(&self.aggregate(aggregate, expr)))
        } else {
            self.failed(format!(
                "`{}` can't aggregate a grouped query; select the aggregate and `get` each group instead",
                aggregate.name()
            ))
        };
        Box::pin(async move { Ok(query.scalar::<Option<T>>().await?.flatten()) })
    }

    /// Prepare a select of one column. A union's other queries keep their own columns, so it can't
    /// have one.
    #[track_caller]
    fn prepare_one_column(&self, method: &str, query: &Select) -> AnyQuery<'static> {
        if !query.unions.is_empty() {
            return self.failed(format!(
                "`{method}` can't select one column of a `union`; select it in each query and use `get`"
            ));
        }
        self.prepare(Statement::Select(query))
    }

    #[track_caller]
    fn failed(&self, message: String) -> AnyQuery<'static> {
        AnyQuery::Failed(crate::abort_with(500, message).at(Location::caller()))
    }

    /// Stream mapped rows from one query, without loading them all.
    ///
    /// ```no_run
    /// # async fn example() -> laravel::Result<()> {
    /// use futures_util::TryStreamExt;
    /// use laravel::db;
    ///
    /// let mut emails = db::table("users").select(["email"]).cursor::<String>();
    /// while let Some(email) = emails.try_next().await? {
    ///     println!("{email}");
    /// }
    /// # Ok(()) }
    /// ```
    #[track_caller]
    pub fn cursor<T: FromRow + Send + 'static>(&self) -> BoxStream<'static, Result<T>> {
        self.prepare(Statement::Select(&self.query)).cursor_as::<T>()
    }

    /// Fetch `size` rows at a time with a limit and an offset, and await `callback` with each page.
    /// The query needs an `order_by`, so pages don't overlap. When `callback` changes the rows
    /// the query matches, use [`Self::chunk_by_id`] instead.
    ///
    /// ```no_run
    /// # async fn example() -> laravel::Result<()> {
    /// use laravel::db;
    ///
    /// db::table("users").order_by("id").chunk(100, async |emails: Vec<String>| {
    ///     println!("{} users", emails.len());
    ///     Ok(())
    /// }).await?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    /// Fails without querying when the query has no `order_by` or `size` is 0. Returns the first
    /// query, mapping, or callback error.
    #[track_caller]
    pub fn chunk<T, F>(&self, size: u64, mut callback: F) -> impl Future<Output = Result<()>> + use<T, F>
    where
        T: FromRow,
        F: AsyncFnMut(Vec<T>) -> Result<()>,
    {
        let execution = self.execution();
        let query = self.query.clone();
        let location = Location::caller();
        async move {
            let execution = execution?;
            if query.order_by.is_empty() {
                return Err(crate::abort_with(500, "`chunk` needs an `order_by`, so pages don't overlap").at(location));
            }
            if size == 0 {
                return Err(crate::abort_with(500, "`chunk` needs a size of at least 1").at(location));
            }
            let mut offset = query.offset.unwrap_or(0);
            let mut remaining = query.limit;
            loop {
                let page_size = remaining.map_or(size, |remaining| remaining.min(size));
                if page_size == 0 {
                    return Ok(());
                }
                let mut page = query.clone();
                page.limit = Some(page_size);
                page.offset = Some(offset);
                let rows = execution.query(Statement::Select(&page)).select_as::<T>().await?;
                let complete = rows.len() as u64 == page_size;
                if !rows.is_empty() {
                    callback(rows).await?;
                }
                if !complete {
                    return Ok(());
                }
                offset += page_size;
                remaining = remaining.map(|remaining| remaining - page_size);
            }
        }
    }

    /// Fetch `size` rows at a time ordered by the integer column `column`, starting each page after
    /// the last key of the previous one, and await `callback` with each page. Pages stay correct
    /// when `callback` updates or deletes rows. The selected columns must include `column`, and this
    /// replaces the query's ordering.
    ///
    /// ```no_run
    /// # async fn example() -> laravel::Result<()> {
    /// use laravel::db::{self, col, values};
    ///
    /// #[derive(db::FromRow)]
    /// struct User { id: i64 }
    ///
    /// db::table("users").filter(col("active").eq(false)).chunk_by_id(100, "id", async |users: Vec<User>| {
    ///     let ids: Vec<i64> = users.iter().map(|user| user.id).collect();
    ///     db::table("users").filter(col("id").is_in(&ids)).update(values! { archived: true }).await?;
    ///     Ok(())
    /// }).await?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    /// Fails without querying when `size` is 0. Returns the first query, key decoding, mapping, or
    /// callback error.
    #[track_caller]
    pub fn chunk_by_id<T, F>(
        &self,
        size: u64,
        column: &str,
        mut callback: F,
    ) -> impl Future<Output = Result<()>> + use<T, F>
    where
        T: FromRow,
        F: AsyncFnMut(Vec<T>) -> Result<()>,
    {
        let execution = self.execution();
        let mut query = self.query.clone();
        query.order_by = vec![col(column).asc()];
        let mut remaining = query.limit;
        let mut offset = query.offset.take();
        let key = column.rsplit('.').next().unwrap_or(column).to_owned();
        let column = col(column);
        let location = Location::caller();
        async move {
            let execution = execution?;
            if size == 0 {
                return Err(crate::abort_with(500, "`chunk_by_id` needs a size of at least 1").at(location));
            }
            let mut after: Option<i64> = None;
            loop {
                let page_size = remaining.map_or(size, |remaining| remaining.min(size));
                if page_size == 0 {
                    return Ok(());
                }
                let mut page = query.clone();
                page.limit = Some(page_size);
                // The query's offset skips rows before the first page only...
                page.offset = offset.take();
                if let Some(after) = after {
                    page.filter.push(column.clone().gt(after));
                }
                let rows: Vec<AnyRow> = execution.query(Statement::Select(&page)).select().await?;
                let complete = rows.len() as u64 == page_size;
                remaining = remaining.map(|remaining| remaining - rows.len() as u64);
                let Some(last) = rows.last() else { return Ok(()) };
                after = Some(last.try_get::<i64>(key.as_str()).map_err(|error| error.at(location))?);
                let rows = rows.iter().map(T::from_row).collect::<Result<Vec<_>>>()?;
                callback(rows).await?;
                if !complete {
                    return Ok(());
                }
            }
        }
    }

    /// Insert one row, or several rows from an array or a `Vec`, and return the number of rows
    /// inserted. Inserting no rows runs no query.
    ///
    /// ```no_run
    /// # async fn example() -> laravel::Result<()> {
    /// use laravel::db::{self, values};
    ///
    /// db::table("users").insert([
    ///     values! { name: "Taylor", votes: 0 },
    ///     values! { name: "Abigail", votes: 3 },
    /// ]).await?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    /// Fails when rows have different columns, or on query errors.
    #[track_caller]
    pub fn insert<R: IntoRows>(&self, rows: R) -> impl Future<Output = Result<u64>> + use<R> {
        self.insert_rows(&rows.into_rows(), Conflict::Fail)
    }

    /// Insert rows, skipping rows that would violate a unique index, and return the number of
    /// rows inserted.
    ///
    /// # Errors
    /// Fails when rows have different columns, or on query errors.
    #[track_caller]
    pub fn insert_or_ignore<R: IntoRows>(&self, rows: R) -> impl Future<Output = Result<u64>> + use<R> {
        self.insert_rows(&rows.into_rows(), Conflict::Ignore)
    }

    /// Insert rows, and update the rows that conflict on the `unique_by` columns instead.
    /// `updates` lists the columns to copy from the incoming row, or is a [`Values`] map that can
    /// use [`excluded`](crate::db::excluded) for the incoming value. Returns the driver's affected
    /// row count, which counts an updated row twice on MySQL.
    ///
    /// ```no_run
    /// # async fn example() -> laravel::Result<()> {
    /// use laravel::db::{self, values};
    ///
    /// db::table("flights")
    ///     .upsert(
    ///         [
    ///             values! { departure: "Oakland", destination: "San Diego", price: 99 },
    ///             values! { departure: "Chicago", destination: "New York", price: 150 },
    ///         ],
    ///         ["departure", "destination"],
    ///         ["price"],
    ///     )
    ///     .await?;
    /// # Ok(()) }
    /// ```
    ///
    /// MySQL updates rows that conflict on any unique index, whatever `unique_by` says. PostgreSQL
    /// and SQLite need a unique index on exactly the `unique_by` columns.
    ///
    /// # Errors
    /// Fails when `unique_by` or `updates` is empty, when rows have different columns, or on query errors.
    #[track_caller]
    pub fn upsert<R, K, U>(&self, rows: R, unique_by: K, updates: U) -> impl Future<Output = Result<u64>> + use<R, K, U>
    where
        R: IntoRows,
        K: IntoIterator<Item: IntoColumn>,
        U: IntoUpdates,
    {
        let rows = rows.into_rows();
        let unique_by: Vec<Expr> = unique_by.into_iter().map(IntoColumn::into_column).collect();
        let updates = updates.into_updates();
        self.insert_rows(
            &rows,
            Conflict::Update {
                unique_by: &unique_by,
                updates: &updates,
            },
        )
    }

    #[track_caller]
    fn insert_rows(&self, rows: &[Values], conflict: Conflict<'_>) -> impl Future<Output = Result<u64>> + use<> {
        let query = if rows.is_empty() {
            None
        } else {
            Some(self.prepare(Statement::Insert {
                query: &self.query,
                rows,
                conflict,
                returning: None,
            }))
        };
        async move {
            match query {
                Some(query) => Ok(query.insert().await?.rows_affected()),
                None => Ok(0),
            }
        }
    }

    /// Insert one row and return its integer `id` column.
    ///
    /// ```no_run
    /// # async fn example() -> laravel::Result<()> {
    /// use laravel::db::{self, values};
    ///
    /// let id = db::table("users").insert_get_id(values! { name: "Taylor", email: "taylor@example.com" }).await?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    /// Fails when the insert returns no `id`, or on query errors.
    #[track_caller]
    #[expect(
        clippy::needless_pass_by_value,
        reason = "callers pass `values!` without a reference"
    )]
    pub fn insert_get_id(&self, row: Values) -> impl Future<Output = Result<i64>> + use<> {
        let location = Location::caller();
        let query = self.prepare(Statement::Insert {
            query: &self.query,
            rows: std::slice::from_ref(&row),
            conflict: Conflict::Fail,
            returning: Some("id"),
        });
        async move {
            query
                .insert_returning_id()
                .await?
                .ok_or_else(|| crate::abort_with(500, "the insert didn't return an `id`").at(location))
        }
    }

    /// Update matching rows and return how many changed. Values are expressions, so
    /// `col("votes") + 1` increments, and a JSON path key sets one key of a JSON column.
    ///
    /// ```no_run
    /// # async fn example() -> laravel::Result<()> {
    /// use laravel::db::{self, col, values};
    ///
    /// db::table("users")
    ///     .filter(col("id").eq(1))
    ///     .update(values! { votes: col("votes") + 1, "options->theme": "dark" })
    ///     .await?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    /// Fails when `values` is empty, when the query has joins, an ordering, a limit, or an offset,
    /// or on query errors.
    #[track_caller]
    #[expect(
        clippy::needless_pass_by_value,
        reason = "callers pass `values!` without a reference"
    )]
    pub fn update(&self, values: Values) -> impl Future<Output = Result<u64>> + use<> {
        let query = self.prepare(Statement::Update {
            query: &self.query,
            values: &values,
        });
        async move { query.update().await }
    }

    /// Add `amount` to a column of matching rows, and return how many changed.
    ///
    /// # Errors
    /// Fails like [`Self::update`].
    #[track_caller]
    pub fn increment<A: IntoExpr>(&self, column: &str, amount: A) -> impl Future<Output = Result<u64>> + use<A> {
        self.update(Values::new().set(column, col(column) + amount))
    }

    /// Subtract `amount` from a column of matching rows, and return how many changed.
    ///
    /// # Errors
    /// Fails like [`Self::update`].
    #[track_caller]
    pub fn decrement<A: IntoExpr>(&self, column: &str, amount: A) -> impl Future<Output = Result<u64>> + use<A> {
        self.update(Values::new().set(column, col(column) - amount))
    }

    /// Update the rows that match `attributes` with `values`, or insert `attributes` and `values`
    /// together as a new row when none match. This checks, then writes, so concurrent callers can
    /// both insert. Use [`Self::upsert`] for an atomic write.
    ///
    /// ```no_run
    /// # async fn example() -> laravel::Result<()> {
    /// use laravel::db::{self, values};
    ///
    /// db::table("users")
    ///     .update_or_insert(values! { email: "taylor@example.com" }, values! { name: "Taylor" })
    ///     .await?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    /// Fails like [`Self::update`] and [`Self::insert`].
    #[track_caller]
    pub fn update_or_insert(&self, attributes: Values, values: Values) -> impl Future<Output = Result<()>> + use<> {
        let execution = self.execution();
        let mut matching = self.query.clone();
        matching.filter.extend(attributes.conditions());
        let mut row = attributes;
        row.merge(&values);
        async move {
            let execution = execution?;
            let exists = execution
                .query(Statement::Exists(&matching))
                .use_write_connection()
                .scalar::<bool>()
                .await?
                .unwrap_or(false);
            if !exists {
                let rows = [row];
                let insert = Statement::Insert {
                    query: &matching,
                    rows: &rows,
                    conflict: Conflict::Fail,
                    returning: None,
                };
                execution.query(insert).insert().await?;
            } else if !values.0.is_empty() {
                let update = Statement::Update {
                    query: &matching,
                    values: &values,
                };
                execution.query(update).update().await?;
            }

            Ok(())
        }
    }

    /// Delete matching rows and return how many were deleted.
    ///
    /// # Errors
    /// Fails when the query has joins, an ordering, a limit, or an offset, or on query errors.
    #[track_caller]
    pub fn delete(&self) -> impl Future<Output = Result<u64>> + use<> {
        let query = self.prepare(Statement::Delete(&self.query));
        async move { query.delete().await }
    }

    /// Delete every row of the table and reset its auto-increment counter. On PostgreSQL this
    /// also truncates tables with foreign keys to it.
    ///
    /// # Errors
    /// Fails when the query's source isn't a table, or on query errors.
    #[track_caller]
    pub fn truncate(&self) -> impl Future<Output = Result<()>> + use<> {
        let execution = self.execution();
        let query = self.query.clone();
        async move {
            let execution = execution?;
            execution.query(Statement::Truncate(&query)).statement().await?;
            if execution.connection.driver() == Driver::Sqlite
                && let SourceKind::Table { name, .. } = &query.from.0
            {
                let schemas = execution
                    .connection
                    .query(concat!(
                        "select 'main' from sqlite_master where name = 'sqlite_sequence' ",
                        "union all select 'temp' from sqlite_temp_master where name = 'sqlite_sequence'",
                    ))
                    .at(execution.location)
                    .select_as::<String>()
                    .await?;
                for schema in schemas {
                    let sql = match schema.as_str() {
                        "temp" => "delete from temp.sqlite_sequence where name = ?",
                        _ => "delete from main.sqlite_sequence where name = ?",
                    };
                    execution
                        .connection
                        .query(sql)
                        .at(execution.location)
                        .bind(name.last().map(String::as_str))
                        .delete()
                        .await?;
                }
            }

            Ok(())
        }
    }

    /// The SQL and bindings this query runs as a select on its connection, for debugging and tests.
    ///
    /// ```
    /// # #[cfg(feature = "database-sqlite")]
    /// # fn example() -> laravel::Result<()> {
    /// use laravel::config::database::{ConnectionConfig, Database};
    /// use laravel::db::{DatabaseManager, Value, col};
    ///
    /// let connection = DatabaseManager::new(&Database::default(), "/tmp").connect(ConnectionConfig::new("sqlite::memory:"))?;
    /// let sql = connection.table("users").filter(col("votes").gt(100)).to_sql()?;
    /// assert_eq!(sql.sql(), r#"select * from "users" where "votes" > ?"#);
    /// let votes: Value = 100.into();
    /// assert_eq!(sql.bindings(), [votes]);
    /// # Ok(()) }
    /// # #[cfg(feature = "database-sqlite")]
    /// # example().unwrap();
    /// ```
    ///
    /// # Errors
    /// Fails when the connection can't be resolved or the query can't compile.
    #[track_caller]
    pub fn to_sql(&self) -> Result<Sql> {
        let location = Location::caller();
        let execution = self.execution()?;
        compile(execution.connection.driver(), Statement::Select(&self.query)).map_err(|error| error.at(location))
    }

    /// The compiled select as a raw query, for reading [`AnyRow`]s or setting [`AnyQuery`] options.
    #[track_caller]
    pub fn into_query(self) -> AnyQuery<'static> {
        self.prepare(Statement::Select(&self.query))
    }

    /// Resolve the connection now, so the default connection and scoped overrides at the call site apply.
    #[track_caller]
    fn execution(&self) -> Result<Execution> {
        let connection = match &self.target {
            Target::Default => crate::db::default_connection()?,
            Target::Connection(connection) => connection.clone(),
        };

        Ok(Execution {
            connection,
            location: Location::caller(),
            use_write_connection: self.use_write_connection,
        })
    }

    /// Resolve, compile, and bind. A failure becomes a query that returns the error when it runs.
    #[track_caller]
    fn prepare(&self, statement: Statement<'_>) -> AnyQuery<'static> {
        match self.execution() {
            Ok(execution) => execution.query(statement),
            Err(error) => AnyQuery::Failed(error),
        }
    }

    fn limited(&self, limit: u64) -> Select {
        let mut query = self.query.clone();
        query.limit = Some(limit);
        query
    }

    /// Select one aggregate. Distinct rows, groups, unions, limits, and offsets change which rows
    /// the aggregate sees, so those queries become a derived table.
    fn aggregate(&self, aggregate: Aggregate, expr: Expr) -> Select {
        let selection = Expr(ExprKind::Aggregate(aggregate, Box::new(expr))).alias("aggregate");
        let query = &self.query;
        if query.distinct
            || !query.group_by.is_empty()
            || !query.unions.is_empty()
            || query.limit.is_some()
            || query.offset.is_some()
        {
            let mut inner = query.clone();
            if inner.columns.is_empty() {
                inner.columns = inner.group_by.iter().cloned().map(Selection::from).collect();
            }
            if inner.limit.is_none() && inner.offset.is_none() {
                inner.order_by.clear();
            }
            let mut outer = Select::new(Source(SourceKind::Subquery {
                query: Arc::new(inner),
                alias: "aggregate_table".into(),
            }));
            outer.columns = vec![selection];
            return outer;
        }
        let mut query = query.clone();
        query.columns = vec![selection];
        query.order_by.clear();
        query.lock = None;
        query
    }
}

/// One row or several, for [`Builder::insert`] and [`Builder::upsert`].
#[diagnostic::on_unimplemented(
    message = "`{Self}` can't be the rows of an insert",
    label = "expected one row or a list of rows",
    note = "pass `db::values! {{ .. }}` for one row, or an array or `Vec` of them for several"
)]
pub trait IntoRows {
    /// Convert into rows.
    fn into_rows(self) -> Vec<Values>;
}

impl IntoRows for Values {
    fn into_rows(self) -> Vec<Values> {
        vec![self]
    }
}

impl<const N: usize> IntoRows for [Values; N] {
    fn into_rows(self) -> Vec<Values> {
        self.into()
    }
}

impl IntoRows for Vec<Values> {
    fn into_rows(self) -> Vec<Values> {
        self
    }
}

/// What [`Builder::upsert`] sets on a conflicting row: column names, each copied from the incoming
/// row, or a [`Values`] map.
#[diagnostic::on_unimplemented(
    message = "`{Self}` can't be the updates of an upsert",
    label = "expected column names or values",
    note = "pass names such as `[\"price\"]`, or `db::values! {{ .. }}` that can use `db::excluded(..)`"
)]
pub trait IntoUpdates {
    /// Convert into the values to set.
    fn into_updates(self) -> Values;
}

impl<const N: usize> IntoUpdates for [&str; N] {
    fn into_updates(self) -> Values {
        self.into_iter().collect::<Vec<_>>().into_updates()
    }
}

impl IntoUpdates for Vec<&str> {
    fn into_updates(self) -> Values {
        self.into_iter().fold(Values::new(), |values, column| {
            values.set(column, super::excluded(column))
        })
    }
}

impl IntoUpdates for Values {
    fn into_updates(self) -> Values {
        self
    }
}
