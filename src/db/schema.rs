//! Create, change, and inspect tables in Rust instead of SQL that differs between databases.
//!
//! Start from a connection or a migration's transaction with `schema()`, describe the table with
//! a [`Blueprint`], and `.await` the change:
//!
//! ```no_run
//! use laravel::db::AnyTransaction;
//!
//! pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
//!     tx.schema()
//!         .create("flights", |table| {
//!             table.id();
//!             table.string("name");
//!             table.string("airline").index();
//!             table.timestamps();
//!         })
//!         .await
//! }
//! ```

mod blueprint;
mod compile;
mod inspect;
mod sqlite;

use std::fmt;
use std::panic::Location;

use futures_util::future::BoxFuture;

use self::compile::Step;
use crate::Result;
use crate::db::sqlx::AssertSqlSafe;
#[cfg(feature = "database-sqlite")]
use crate::db::transaction::ManagedTransaction;
use crate::db::{AnyConnection, AnyQuery, AnyTransaction, Driver};

pub use self::blueprint::{
    Blueprint, ColumnDefinition, ForeignColumns, ForeignKeyDefinition, IndexDefinition, IntoColumns, IntoIndexName,
};
pub use self::inspect::{Column, Index, Table};

impl AnyConnection {
    /// Create, change, and inspect this connection's tables. Each change commits as it runs.
    ///
    /// ```no_run
    /// # async fn example(db: &laravel::db::AnyConnection) -> laravel::Result<()> {
    /// if !db.schema().has_table("flights").await? {
    ///     db.schema().create("flights", |table| {
    ///         table.id();
    ///         table.string("name");
    ///     }).await?;
    /// }
    /// # Ok(()) }
    /// ```
    pub fn schema(&self) -> Schema<'_> {
        Schema {
            on: On::Connection(self),
        }
    }
}

impl AnyTransaction<'_> {
    /// Create, change, and inspect tables in this transaction.
    ///
    /// ```no_run
    /// # async fn example(tx: &mut laravel::db::AnyTransaction<'_>) -> laravel::Result<()> {
    /// tx.schema().alter("users", |table| {
    ///     table.string("nickname").nullable();
    /// }).await?;
    /// # Ok(()) }
    /// ```
    pub fn schema(&mut self) -> Schema<'_> {
        Schema {
            on: On::Transaction(self),
        }
    }
}

/// The tables of a connection or transaction, from `schema()`. Each method takes the schema, so
/// call `schema()` again for the next change.
pub struct Schema<'a> {
    on: On<'a>,
}

impl fmt::Debug for Schema<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Schema")
            .field("driver", &self.on.driver())
            .finish_non_exhaustive()
    }
}

impl<'a> Schema<'a> {
    #[track_caller]
    fn change(self, operation: Operation) -> Change<'a> {
        Change {
            on: self.on,
            operation,
            location: Location::caller(),
        }
    }

    /// Create a table with the columns, indexes, and constraints `define` adds to its blueprint.
    ///
    /// ```no_run
    /// # async fn example(tx: &mut laravel::db::AnyTransaction<'_>) -> laravel::Result<()> {
    /// use laravel::db::col;
    ///
    /// tx.schema().create("posts", |table| {
    ///     table.id();
    ///     table.foreign_id("user_id").constrained().cascade_on_delete();
    ///     table.string("title");
    ///     table.string("status").default("draft");
    ///     table.integer("votes").default(0);
    ///     table.timestamps();
    ///
    ///     table.check("posts_votes_check", col("votes").ge(0));
    /// }).await?;
    /// # Ok(()) }
    /// ```
    #[track_caller]
    pub fn create(self, table: impl Into<String>, define: impl FnOnce(&mut Blueprint)) -> Change<'a> {
        let mut blueprint = Blueprint::new(table.into());
        define(&mut blueprint);
        self.change(Operation::Create(blueprint))
    }

    /// Change a table: add, change, rename, or drop its columns, indexes, and constraints. SQLite
    /// can't change columns, primary keys, foreign keys, or checks in place, or add columns that
    /// need a computed value, so it rebuilds the table with its rows and indexes.
    ///
    /// ```no_run
    /// # async fn example(tx: &mut laravel::db::AnyTransaction<'_>) -> laravel::Result<()> {
    /// tx.schema().alter("users", |table| {
    ///     table.string("nickname").nullable().after("name");
    ///     table.string("name").length(100).change();
    ///     table.rename_column("bio", "about");
    ///     table.drop_column("legacy_flags");
    /// }).await?;
    /// # Ok(()) }
    /// ```
    #[track_caller]
    pub fn alter(self, table: impl Into<String>, define: impl FnOnce(&mut Blueprint)) -> Change<'a> {
        let mut blueprint = Blueprint::new(table.into());
        define(&mut blueprint);
        self.change(Operation::Alter(blueprint))
    }

    /// Drop a table. It fails when the table doesn't exist.
    #[track_caller]
    pub fn drop(self, table: impl Into<String>) -> Change<'a> {
        self.change(Operation::Drop {
            table: table.into(),
            if_exists: false,
        })
    }

    /// Drop a table if it exists.
    #[track_caller]
    pub fn drop_if_exists(self, table: impl Into<String>) -> Change<'a> {
        self.change(Operation::Drop {
            table: table.into(),
            if_exists: true,
        })
    }

    /// Rename a table. Its indexes and foreign keys keep their names. On PostgreSQL, its primary
    /// key takes the new table's name, so [`Blueprint::drop_primary`] finds it.
    #[track_caller]
    pub fn rename(self, from: impl Into<String>, to: impl Into<String>) -> Change<'a> {
        self.change(Operation::Rename {
            from: from.into(),
            to: to.into(),
        })
    }

    /// On PostgreSQL, create the pgvector extension if it doesn't exist, so tables can have
    /// [`vector`](Blueprint::vector) columns. Other databases fail.
    #[track_caller]
    pub fn ensure_vector_extension(self) -> Change<'a> {
        self.change(Operation::VectorExtension)
    }
}

/// What a [`Change`] does, in a form the compiler turns into each database's DDL.
#[derive(Clone, Debug)]
pub(crate) enum Operation {
    Create(Blueprint),
    Alter(Blueprint),
    Drop { table: String, if_exists: bool },
    Rename { from: String, to: String },
    VectorExtension,
}

/// A schema change from [`Schema`]. It runs when you `.await` it, and [`Self::to_sql`] shows its
/// statements.
#[must_use = "a schema change runs only when you `.await` it"]
pub struct Change<'a> {
    on: On<'a>,
    operation: Operation,
    location: &'static Location<'static>,
}

impl fmt::Debug for Change<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Change")
            .field("driver", &self.on.driver())
            .field("operation", &self.operation)
            .finish_non_exhaustive()
    }
}

impl Change<'_> {
    /// The statements this change runs, in order, for review and tests.
    ///
    /// ```
    /// # #[cfg(feature = "database-sqlite")]
    /// # fn example() -> laravel::Result<()> {
    /// use laravel::config::database::{ConnectionConfig, Database};
    /// use laravel::db::DatabaseManager;
    ///
    /// let db = DatabaseManager::new(&Database::default(), "/tmp").connect(ConnectionConfig::new("sqlite::memory:"))?;
    /// let sql = db.schema().create("tags", |table| {
    ///     table.id();
    ///     table.string("name").unique();
    /// }).to_sql()?;
    /// assert_eq!(sql, [
    ///     "create table `tags` (`id` integer primary key autoincrement not null, `name` varchar not null)",
    ///     "create unique index `tags_name_unique` on `tags` (`name`)",
    /// ]);
    /// # Ok(()) }
    /// # #[cfg(feature = "database-sqlite")]
    /// # example().unwrap();
    /// ```
    ///
    /// # Errors
    /// Fails when the change can't compile for the database, such as a vector column on SQLite.
    /// Fails on SQLite when the change rebuilds the table, renames an index, or drops a column,
    /// because these read the table's current definition from the database.
    pub fn to_sql(&self) -> Result<Vec<String>> {
        let steps = compile::plan(self.on.driver(), &self.operation).map_err(|error| error.at(self.location))?;
        steps
            .into_iter()
            .map(|step| match step {
                Step::Sql(sql) => Ok(sql),
                Step::Rebuild(_) | Step::RenameIndex { .. } | Step::DropColumns { .. } => Err(crate::abort_with(
                    500,
                    "SQLite makes this change from the table's current definition, so it has no SQL until it runs",
                )
                .at(self.location)),
            })
            .collect()
    }
}

impl<'a> IntoFuture for Change<'a> {
    type Output = Result<()>;
    type IntoFuture = BoxFuture<'a, Result<()>>;

    fn into_future(self) -> Self::IntoFuture {
        let Self {
            on,
            operation,
            location,
        } = self;
        Box::pin(async move {
            let steps = compile::plan(on.driver(), &operation).map_err(|error| error.at(location))?;
            match on {
                On::Connection(connection) if connection.driver() == Driver::Sqlite => {
                    transaction(connection, async |tx| sqlite_steps(tx, location, steps).await)
                        .await
                        .map_err(|error| error.at(location))
                }
                On::Transaction(tx) if tx.driver() == Driver::Sqlite => sqlite_steps(tx, location, steps).await,
                mut on => {
                    for step in steps {
                        let Step::Sql(sql) = step else {
                            unreachable!("only SQLite plans steps that read the table's definition");
                        };
                        on.query(sql).at(location).statement().await?;
                    }
                    Ok(())
                }
            }
        })
    }
}

/// Run `callback` in a transaction for schema changes. On SQLite, the transaction runs with foreign
/// key enforcement off, because SQLite rebuilds a table by dropping the old one, which would run the
/// `on delete` actions of the rows that reference it. SQLite ignores the setting inside a
/// transaction, so it changes before the transaction begins and changes back after it ends, and
/// every foreign key is checked before the transaction commits.
pub(super) async fn transaction<T>(
    connection: &AnyConnection,
    callback: impl AsyncFnOnce(&mut AnyTransaction<'_>) -> Result<T>,
) -> Result<T> {
    #[cfg(feature = "database-sqlite")]
    if let AnyConnection::Sqlite(connection) = connection {
        let (tx, off) = connection.begin_without_foreign_keys().await?;
        let mut tx = AnyTransaction::from(tx);
        let result = match tx.scope(callback).await {
            Ok(value) if off.is_some() => check_foreign_keys(&mut tx).await.map(|()| value),
            result => result,
        };
        let result = match result {
            Ok(value) => tx.commit().await.map(|()| value),
            Err(error) => tx.rollback_after_error(&error).await.and(Err(error)),
        };
        let restored = match off {
            Some(off) => off.restore().await,
            None => Ok(()),
        };
        let value = result?;
        restored?;
        return Ok(value);
    }
    connection.transaction(callback).await
}

/// Fail when a row references a row that doesn't exist, which SQLite doesn't check while
/// enforcement is off.
#[cfg(feature = "database-sqlite")]
async fn check_foreign_keys(tx: &mut AnyTransaction<'_>) -> Result<()> {
    let violations = tx.query("pragma foreign_key_check").select().await?;
    let Some(violation) = violations.first() else {
        return Ok(());
    };
    let table: String = violation.try_get("table")?;
    let parent: String = violation.try_get("parent")?;
    Err(crate::abort_with(
        500,
        format!("the change leaves rows in `{table}` that reference missing rows in `{parent}`"),
    ))
}

/// Run a SQLite change's steps in one transaction, so a failure leaves the tables as they were.
async fn sqlite_steps(
    tx: &mut (dyn Statements + Send + '_),
    location: &'static Location<'static>,
    steps: Vec<Step>,
) -> Result<()> {
    // A connection resolves `rename column` and `drop column` against the schema it read last,
    // which lacks columns other connections added since. Reading `sqlite_master` first makes
    // SQLite check the schema version and reload a stale schema.
    tx.query("select count(*) from sqlite_master".into())
        .at(location)
        .scalar::<i64>()
        .await?;
    for step in steps {
        let task = match step {
            Step::Sql(sql) => {
                tx.query(sql).at(location).statement().await?;
                continue;
            }
            Step::Rebuild(rebuild) => sqlite::Task::Rebuild(rebuild),
            Step::RenameIndex { table, from, to } => sqlite::Task::RenameIndex { table, from, to },
            Step::DropColumns { table, columns } => sqlite::Task::DropColumns { table, columns },
        };
        sqlite::run(tx, location, task).await?;
    }

    Ok(())
}

/// Where a schema change runs.
enum On<'a> {
    Connection(&'a AnyConnection),
    Transaction(&'a mut (dyn Statements + Send + 'a)),
}

impl On<'_> {
    fn driver(&self) -> Driver {
        match self {
            Self::Connection(connection) => connection.driver(),
            Self::Transaction(tx) => tx.driver(),
        }
    }

    fn query(&mut self, sql: String) -> AnyQuery<'_> {
        match self {
            Self::Connection(connection) => connection.query(AssertSqlSafe(sql)),
            Self::Transaction(tx) => tx.query(sql),
        }
    }
}

/// A transaction, erased so [`Schema`] needs one lifetime.
trait Statements {
    fn driver(&self) -> Driver;
    fn query(&mut self, sql: String) -> AnyQuery<'_>;
}

impl Statements for AnyTransaction<'_> {
    fn driver(&self) -> Driver {
        Self::driver(self)
    }

    fn query(&mut self, sql: String) -> AnyQuery<'_> {
        Self::query(self, AssertSqlSafe(sql))
    }
}
