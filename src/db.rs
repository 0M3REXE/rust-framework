//! Named, lazy `SQLx` connections with scoped read and write routing.
//!
//! ```no_run
//! # #[cfg(feature = "database-sqlite")]
//! # async fn example() -> laravel::Result<()> {
//! use laravel::db::{self, sqlx::{Row, Sqlite}};
//! let connection = db::default_connection_for::<Sqlite>()?;
//! let users = connection.query("SELECT name FROM users WHERE active = ?")
//!     .bind(true).select().await?;
//! for user in users {
//!     let name: String = user.try_get("name")?;
//! }
//! # Ok(()) }
//! ```

mod backend;
mod builder;
pub(crate) mod callbacks;
mod connection;
pub(crate) mod defaults;
mod diagnostics;
mod literal;
pub(crate) mod migrations;
mod neutral;
mod pools;
mod query;
pub(crate) mod routing;
pub mod schema;
pub(crate) mod template;
mod transaction;

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use crate::Result;
use crate::config::database::{ConnectionConfig, Database as DatabaseConfig};
use crate::container::{Inject, Registrar};
use crate::foundation::ServiceProvider;

use self::diagnostics::Diagnostics;
use self::migrations::refresh::Refresh;
use self::pools::{Lifecycle, Mode, Pools};
use self::routing::RoutingState;

pub use self::backend::Backend;
pub use self::builder::{
    Builder, Condition, Direction, Expr, InOrderOfColumn, IntoColumn, IntoCondition, IntoExpr, IntoList, IntoRows,
    IntoSelections, IntoUpdates, MultipleRecordsFound, Order, Raw, RecordNotFound, Search, Selection, Source, Sql,
    Values, Vector, all, any, col, excluded, exists, expr, random, search, sub, table, vector,
};
pub(crate) use self::builder::{ColumnName, ExprKind, On, Requalify, SourceKind, row_number};
pub use self::callbacks::{AfterCommitError, after_commit};
pub use self::connection::Connection;
pub use self::diagnostics::{Binding, QueryInfo, is_lost_connection, is_unique_violation};
pub use self::literal::Literal;
pub use self::migrations::Migrations;
#[doc(hidden)]
pub use self::migrations::{Migration as __Migration, Step as __Step, StepFuture as __StepFuture};
#[doc(hidden)]
pub use self::neutral::__decode_enum;
pub(crate) use self::neutral::text_newtype;
pub use self::neutral::{
    AnyConnection, AnyQuery, AnyQueryResult, AnyResultSet, AnyRow, AnyTransaction, ColumnIndex, Decode, Driver,
    EncodedJson, FromRow, JsonElement, Nullable, Value,
};
pub use self::query::{Query, ResultSet};
pub use self::transaction::Transaction;
pub use crate::__db_values as values;
/// Bind and decode fieldless enums as text on driver-neutral queries.
/// The type must implement Serde `Serialize` and `Deserialize`. The derive uses their string
/// representation, renames, and aliases. Non-string serialization fails before query execution.
/// Use `db::Json` for enums with associated data or structured representations.
///
/// ```no_run
/// # async fn example() -> laravel::Result<()> {
/// use laravel::db;
/// #[derive(serde::Serialize, serde::Deserialize, db::Enum)]
/// #[serde(rename_all = "snake_case")]
/// enum Status { Pending, Active }
/// let status = Status::Active;
/// let ip: std::net::IpAddr = "2001:db8::42".parse()?;
/// db::query!("INSERT INTO users (status, ip) VALUES ({status}, {ip})").insert().await?;
/// let row = db::query!("SELECT status, ip FROM users LIMIT 1").select_one().await?.unwrap();
/// let status: Status = row.try_get("status")?;
/// let ip: std::net::IpAddr = row.try_get("ip")?;
/// # Ok(()) }
/// ```
///
/// ```compile_fail
/// #[derive(serde::Serialize, serde::Deserialize, laravel::db::Enum)]
/// enum Status { Active { id: i64 } }
/// ```
pub use laravel_rust_macros::Enum;
/// Map named struct fields from database columns, with optional `#[db(rename = "column")]` attributes.
/// The derive uses the driver-neutral codecs. Missing columns and incompatible values return errors.
/// `SQLx`'s own `query_as` uses `SQLx`'s `FromRow` trait, not this one.
pub use laravel_rust_macros::FromRow;
/// Bind a serializable application type as JSON. When the type also implements `Deserialize`,
/// it decodes from a JSON column too, so it works as a `FromRow` field.
///
/// ```no_run
/// # async fn example() -> laravel::Result<()> {
/// use laravel::db;
/// #[derive(serde::Serialize, db::Json)]
/// struct Preferences { theme: String }
/// let preferences = Preferences { theme: "dark".into() };
/// db::query!("INSERT INTO users (preferences) VALUES ({preferences})").insert().await?;
/// # Ok(()) }
/// ```
pub use laravel_rust_macros::Json;
/// Compile a directory of migrations into the binary, returning [`Migrations`].
///
/// The path is relative to the crate's `Cargo.toml`. Each `.rs` file in the directory, but not in
/// its subdirectories, is a migration named after the file, such as
/// `2026_10_27_143000_create_posts_table`. Migrations run in name order.
///
/// A migration has one public `migrate` function. Migrations only run forward, so a file that
/// defines `up` or `down` is a compile error. To change or undo a migration that has run, add a new
/// one. `migrate` takes one parameter, which decides how it runs:
///
/// - `&mut AnyTransaction<'_>` runs it in a transaction, which also records it in the
///   `migrations` table. If it fails, neither its changes nor the record are kept. On MySQL, a DDL
///   statement commits everything before it and ends the transaction, so changes up to the failure
///   can stay.
/// - `&AnyConnection` runs it without a transaction, for statements that can't run in one, such as
///   PostgreSQL's `CREATE INDEX CONCURRENTLY`. The record is written once it succeeds.
///
/// ```ignore
/// // database/migrations/2026_10_27_143000_create_posts_table.rs
/// use laravel::db::AnyTransaction;
///
/// pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
///     tx.query("CREATE TABLE posts (id BIGSERIAL PRIMARY KEY, title TEXT NOT NULL)").statement().await?;
///     Ok(())
/// }
/// ```
///
/// Editing a migration rebuilds the crate. Adding or removing one doesn't, because Cargo can't
/// watch a directory for a macro. Have the crate's `build.rs` print
/// `cargo::rerun-if-changed=database/migrations`, as the
/// [migrations guide](https://github.com/laravel/rust-framework/blob/main/docs/migrations.md#rebuilding-after-adding-a-migration)
/// shows.
pub use laravel_rust_macros::migrations;
/// Build a raw query with borrowed captured values and driver-specific placeholders.
///
/// `{value}` or `{user.id}` binds a borrowed value. `{...values}` or `{...user.roles}`
/// binds each item of a borrowed collection. `{...users(name, email)}` expands rows
/// using those borrowed fields, with parentheses around each row.
/// Empty expansions fail before the query acquires a connection. Use `{{` and `}}` for literal
/// braces, including inside quoted SQL or comments. The macro rejects bindings inside quotes or comments.
/// `--`, `/* */` and `#` start comments, except that `#>`, `#>>` and `#-` are JSON operators.
/// The macro evaluates the connection expression once and does not consume it. A transaction
/// stays mutably borrowed until the returned query is executed or dropped.
/// Without a receiver, the macro resolves the effective default connection at construction. If
/// that fails, running the query returns the error, so the caller doesn't need to return a
/// `Result`. Inside a transaction on the same connection, the query joins it. Use
/// `outside_transaction()` on a connection to run beside the transaction instead.
/// The database checks the SQL at execution. Nothing checks it against a schema at compilation.
/// The macro rejects manual `?` and `$1` parameters. Use ordinary `query().bind()` for SQL
/// containing `?` operators or dialect syntax outside the template lexer.
///
/// ```no_run
/// # #[cfg(feature = "database-sqlite")]
/// # async fn example() -> laravel::Result<()> {
/// use laravel::db::{self, sqlx::Sqlite};
/// let connection = db::default_connection_for::<Sqlite>()?;
/// let email = String::from("taylor@example.com");
/// let roles = vec!["admin", "editor"];
/// let users = db::query!(connection,
///     "SELECT * FROM users WHERE email = {email} AND role IN ({...roles})"
/// ).select().await?;
/// let mut transaction = connection.begin().await?;
/// let active = true;
/// db::query!(transaction, "UPDATE users SET active = {active} WHERE email = {email}")
///     .update().await?;
/// transaction.commit().await?;
/// println!("{email}: {} roles", roles.len());
/// # Ok(()) }
/// ```
///
/// ```no_run
/// # async fn example() -> laravel::Result<()> {
/// let email = "taylor@example.com";
/// let user = laravel::db::query!("SELECT id FROM users WHERE email = {email}")
///     .select_one().await?;
/// if let Some(user) = user {
///     let id: i64 = user.try_get("id")?;
/// }
/// # Ok(()) }
/// ```
///
/// ```no_run
/// # struct NewUser { name: String, email: String }
/// # async fn bulk(users: Vec<NewUser>) -> laravel::Result<()> {
/// use laravel::db;
/// let inserted = db::query!("INSERT INTO users (name, email) VALUES {...users(name, email)}")
///     .insert().await?;
/// println!("{} users inserted", inserted.rows_affected());
/// # Ok(()) }
/// ```
///
/// ```compile_fail
/// use laravel::db::{self, Connection, sqlx::Sqlite};
/// fn invalid(connection: Connection<Sqlite>, email: String) {
///     db::query!(connection, "SELECT '{email}'");
/// }
/// ```
pub use laravel_rust_macros::query;
/// Write SQL that the query builder doesn't model, binding captured values.
///
/// A string literal follows `db::query!`'s template rules. `{value}` binds a borrowed value,
/// `{...values}` binds each item of a collection, and `{{` and `}}` are literal braces. The
/// builder numbers placeholders for the connection's driver. The result is a [`Raw`], which works
/// as a condition, a value, a selected column, an ordering, or a table.
///
/// ```
/// use laravel::db::{self, col};
///
/// let minimum = 100;
/// let roles = ["admin", "editor"];
/// let query = db::table("users")
///     .add_select([db::raw!("upper(email)").alias("email")])
///     .filter(db::raw!("votes + bonus > {minimum}"))
///     .filter(db::raw!("role in ({...roles})"));
/// ```
///
/// Any argument that isn't a literal must implement `sqlx::SqlSafeStr`, so SQL built at run time
/// needs [`AssertSqlSafe`](sqlx::AssertSqlSafe). The builder copies that SQL as written, without
/// bindings, so it can use PostgreSQL's `?` operators:
///
/// ```
/// use laravel::db::{self, sqlx::AssertSqlSafe};
///
/// let function = "max";
/// let latest = db::raw!(AssertSqlSafe(format!("{function}(created_at)")));
/// ```
///
/// Captures must sit outside SQL quotes, and `?` placeholders and row expansions belong to
/// `db::query!`:
///
/// ```compile_fail
/// let name = "Taylor";
/// let fragment = laravel::db::raw!("name = '{name}'");
/// ```
///
/// ```compile_fail
/// let fragment = laravel::db::raw!("votes > ?");
/// ```
///
/// ```compile_fail
/// let users = vec![("Taylor",)];
/// let fragment = laravel::db::raw!("({...users(0)})");
/// ```
///
/// ```compile_fail
/// let fragment = laravel::db::raw!(String::from("votes > 1"));
/// ```
pub use laravel_rust_macros::raw;
#[doc(hidden)]
pub use serde::Serialize as __Serialize;
#[doc(hidden)]
pub use serde::de::DeserializeOwned as __DeserializeOwned;
/// `SQLx`, re-exported so applications use the framework's driver and value types.
pub use sqlx;
/// Explicit JSON binding and decoding, including arbitrary serializable structs.
/// `Json(None::<i64>)` represents JSON null; `None::<Json<i64>>` represents SQL NULL.
pub use sqlx::types::Json;

struct Entry {
    id: u64,
    name: String,
    config: ConnectionConfig,
    base_path: PathBuf,
    pools: Mutex<Arc<Pools>>,
    diagnostics: Arc<Diagnostics>,
    global_diagnostics: Arc<Diagnostics>,
    lifecycle: Arc<Lifecycle>,
}

impl Entry {
    /// A definition with the identity `id`, which a transaction's queries join by. Keep a registered
    /// name's identity when its definition changes, so a transaction open on it keeps its queries.
    fn new(
        id: Option<u64>,
        name: String,
        config: ConnectionConfig,
        manager: &DatabaseManager,
        mode: Mode,
    ) -> Arc<Self> {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);

        let pools = Pools::new(mode, &config);
        Arc::new(Self {
            id: id.unwrap_or_else(|| NEXT_ID.fetch_add(1, Ordering::Relaxed)),
            name,
            config,
            base_path: manager.base_path.clone(),
            pools: Mutex::new(Arc::new(pools)),
            diagnostics: Arc::default(),
            global_diagnostics: Arc::clone(&manager.diagnostics),
            lifecycle: Arc::clone(&manager.lifecycle),
        })
    }

    /// The dialect of `DB`'s connections. MySQL and MariaDB share a backend, and the source tells
    /// them apart.
    fn driver<DB: Backend>(&self) -> Driver {
        match DB::DRIVER {
            Driver::MySql if self.config.source.is_mariadb() => Driver::MariaDb,
            driver => driver,
        }
    }

    fn pools(&self) -> Arc<Pools> {
        Arc::clone(&self.pools.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Where writes go: a test's own database, the writer's URL, or the connection's source.
    fn writer_source(&self) -> crate::config::database::Source {
        use crate::config::database::Source;

        if let Some(database) = self.pools().mode().database() {
            return database.clone();
        }
        match self.config.write.as_ref().and_then(|write| write.url.clone()) {
            Some(url) => Source::Url(url),
            None => self.config.source.clone(),
        }
    }

    fn disconnect(&self) {
        self.connect_with(self.pools().mode().clone());
    }

    /// Replace the pools with fresh ones that connect as `mode` says, and retire the old ones.
    fn connect_with(&self, mode: Mode) -> Arc<Pools> {
        let fresh = Arc::new(Pools::new(mode, &self.config));
        let old = std::mem::replace(&mut *self.pools.lock().unwrap_or_else(PoisonError::into_inner), fresh);
        old.retire();
        old
    }

    fn routing(&self) -> Option<Arc<RoutingState>> {
        crate::context::Context::current().map(|context| context.database_routing(self.id))
    }
}

impl Drop for Entry {
    fn drop(&mut self) {
        let pools = self.pools.get_mut().unwrap_or_else(PoisonError::into_inner);
        pools.release(&self.lifecycle);
    }
}

struct Registry {
    default: String,
    connections: BTreeMap<String, Arc<Entry>>,
}

/// Application-owned connection definitions. Registration and lookup never open a database.
pub struct DatabaseManager {
    id: u64,
    base_path: PathBuf,
    registry: Mutex<Registry>,
    diagnostics: Arc<Diagnostics>,
    lifecycle: Arc<Lifecycle>,
    refresh: OnceLock<Refresh>,
}

impl DatabaseManager {
    /// Build a manager from configuration, without parsing URLs or constructing pools.
    pub fn new(config: &DatabaseConfig, base_path: impl Into<PathBuf>) -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);

        let manager = Self {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            base_path: base_path.into(),
            diagnostics: Arc::default(),
            lifecycle: Arc::default(),
            refresh: OnceLock::new(),
            registry: Mutex::new(Registry {
                default: config.default.clone(),
                connections: BTreeMap::new(),
            }),
        };
        for (name, config) in &config.connections {
            manager.add_connection(name, config.clone());
        }

        manager
    }

    /// Add or replace a definition. Existing handles keep their configuration, and a transaction open
    /// on the name keeps the queries of old and new handles. A replaced definition's pools close once
    /// no handle, query or transaction still uses them.
    /// Call it safely in provider boot hooks, in `booted` callbacks, and during requests.
    pub fn add_connection(&self, name: impl Into<String>, config: ConnectionConfig) {
        let name = name.into();
        let mode = self.mode(&name);
        let old = {
            let mut registry = self.registry.lock().unwrap_or_else(PoisonError::into_inner);
            let id = registry.connections.get(&name).map(|entry| entry.id);
            let entry = Entry::new(id, name.clone(), config, self, mode);
            registry.connections.insert(name, entry)
        };
        drop(old);
    }

    /// Choose the default for future lookups. The default is application-wide, not a per-request setting.
    pub fn set_default_connection(&self, name: impl Into<String>) {
        let name = name.into();
        self.registry.lock().unwrap_or_else(PoisonError::into_inner).default = name;
    }

    /// Return the effective default name, including this task's scoped override.
    ///
    /// ```no_run
    /// # async fn example() {
    /// let name = laravel::db::manager().default_connection_name();
    /// # }
    /// ```
    pub fn default_connection_name(&self) -> String {
        defaults::name(self.id).unwrap_or_else(|| {
            self.registry
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .default
                .clone()
        })
    }

    /// Return registered names in sorted order, including definitions never opened.
    ///
    /// ```no_run
    /// # async fn example() {
    /// let names = laravel::db::manager().connection_names();
    /// # }
    /// ```
    pub fn connection_names(&self) -> Vec<String> {
        self.registry
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .connections
            .keys()
            .cloned()
            .collect()
    }

    /// Return a copy of a named definition without parsing URLs or opening pools.
    /// Mutating the copy does not change the registered definition.
    ///
    /// # Errors
    /// Fails when the name is undefined.
    ///
    /// ```no_run
    /// # async fn example() -> laravel::Result<()> {
    /// let config = laravel::db::manager().configuration("reporting")?;
    /// # Ok(()) }
    /// ```
    pub fn configuration(&self, name: &str) -> Result<ConnectionConfig> {
        Ok(self.entry(name)?.config.clone())
    }

    /// Run a future with a task-local default for this manager, without changing its shared default.
    /// Nested scopes restore the previous name even on panic or cancellation. Concurrent futures
    /// are isolated. Captured contexts and framework-spawned tasks inherit the override. Raw Tokio
    /// tasks and fresh application scopes do not. Connection lookup resolves the name lazily.
    ///
    /// ```no_run
    /// # async fn example() -> laravel::Result<()> {
    /// let manager = laravel::db::manager();
    /// manager.using_connection("reporting", async {
    ///     assert_eq!(laravel::db::manager().default_connection_name(), "reporting");
    /// }).await;
    /// # Ok(()) }
    /// ```
    pub async fn using_connection<F: Future>(&self, name: impl Into<String>, future: F) -> F::Output {
        defaults::using(self.id, name.into(), future).await
    }

    /// Resolve the effective default without opening any physical connection.
    ///
    /// # Errors
    /// Fails for missing definitions, or for drivers that are unsupported or disabled.
    #[track_caller]
    pub fn default_connection(&self) -> Result<AnyConnection> {
        self.connection(&self.default_connection_name())
    }

    /// Resolve a named connection without opening it. Clones share lazy reader and writer pools.
    /// Use [`AnyConnection::typed`] for a connection of one backend.
    ///
    /// # Errors
    /// Fails for missing definitions, or for drivers that are unsupported or disabled.
    #[track_caller]
    pub fn connection(&self, name: &str) -> Result<AnyConnection> {
        AnyConnection::new(self.entry(name)?)
    }

    #[track_caller]
    fn entry(&self, name: &str) -> Result<Arc<Entry>> {
        let entry = self
            .registry
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .connections
            .get(name)
            .cloned();

        match entry {
            Some(entry) => Ok(entry),
            None => Err(crate::abort_with(
                500,
                format!("database connection `{name}` isn't defined"),
            )),
        }
    }

    /// Create an unregistered connection. Keep the handle to reuse its pools. Creation does no I/O.
    /// Dropping the last handle closes its pools. A native pool taken from the handle closes with its
    /// own last clone instead.
    ///
    /// # Errors
    /// Fails if the definition uses an unsupported or disabled driver.
    pub fn connect(&self, config: ConnectionConfig) -> Result<AnyConnection> {
        AnyConnection::new(Entry::new(None, "on-demand".into(), config, self, Mode::Configured))
    }

    /// How a connection named `name` connects: as configured, or as a test's.
    fn mode(&self, name: &str) -> Mode {
        self.refresh
            .get()
            .map_or(Mode::Configured, |refresh| refresh.mode(name))
    }

    /// Retire both pools. Existing logical handles reconnect lazily, and checked-out transactions may finish.
    /// Unknown names are ignored. The connection keeps its sticky and forced-writer routing state.
    pub fn disconnect(&self, name: &str) {
        if let Ok(entry) = self.entry(name) {
            entry.disconnect();
        }
    }

    /// Give future lookups fresh pools for the same definition. Existing handles and transactions keep
    /// the old pools, which close once they're released. Call `disconnect` first to retire them
    /// immediately. The connection keeps its sticky and forced-writer routing state. Unknown names are
    /// ignored.
    pub fn purge(&self, name: &str) {
        let mode = self.mode(name);
        let old = {
            let mut registry = self.registry.lock().unwrap_or_else(PoisonError::into_inner);
            registry.connections.get_mut(name).map(|entry| {
                let fresh = Entry::new(Some(entry.id), entry.name.clone(), entry.config.clone(), self, mode);
                std::mem::replace(entry, fresh)
            })
        };
        drop(old);
    }

    /// Remove a definition from future lookups. Existing handles and transactions remain valid,
    /// and the definition's pools close once they are released.
    pub fn remove_connection(&self, name: &str) {
        let old = self
            .registry
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .connections
            .remove(name);
        drop(old);
    }

    /// Permanently close this manager's initialized pools and wait for checked-out connections.
    /// Closing begins immediately, even if the returned future is dropped. Existing transactions may
    /// finish, but no handle can acquire or reopen a pool afterward. Unused definitions stay unopened.
    /// Shutdown covers pools that handles can still reach, their native clones, and retired generations.
    /// A native pool that outlived every handle to its connection belongs to the application and stays open.
    /// Do not await the shutdown while you hold a connection yourself. Custom runtimes should bound the wait.
    ///
    /// ```no_run
    /// # async fn example(manager: &laravel::db::DatabaseManager) {
    /// let closing = manager.shutdown();
    /// let _ = tokio::time::timeout(std::time::Duration::from_secs(5), closing).await;
    /// # }
    /// ```
    pub fn shutdown(&self) -> impl Future<Output = ()> + Send + use<> {
        self.lifecycle.shutdown()
    }
}

impl fmt::Debug for DatabaseManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (default, names) = {
            let registry = self.registry.lock().unwrap_or_else(PoisonError::into_inner);
            (
                registry.default.clone(),
                registry.connections.keys().cloned().collect::<Vec<_>>(),
            )
        };
        f.debug_struct("DatabaseManager")
            .field("default", &default)
            .field("connections", &names)
            .finish()
    }
}

/// Resolve the application's database manager from its context.
///
/// # Panics
/// Panics outside an application context, or when the manager has not been registered.
#[track_caller]
#[must_use]
pub fn manager() -> Inject<DatabaseManager> {
    crate::container::built("laravel::db::manager()")
}

/// Resolve the effective default driver-neutral connection, without opening it.
///
/// # Errors
/// Fails for missing definitions, or for drivers that are unsupported or disabled.
/// # Panics
/// Panics outside an application context.
#[track_caller]
pub fn default_connection() -> Result<AnyConnection> {
    manager().default_connection()
}

/// An empty query on the default connection, for `db::query!` without a connection. When the
/// default connection can't be resolved, running the query returns the error, so the macro works
/// in code that doesn't return a `Result`.
#[doc(hidden)]
#[track_caller]
pub fn __query_default_connection() -> neutral::AnyQuery<'static> {
    match default_connection() {
        Ok(connection) => connection.query(""),
        Err(error) => neutral::AnyQuery::Failed(error),
    }
}

/// Resolve a named driver-neutral connection, without opening it.
///
/// # Errors
/// Fails for missing definitions, or for drivers that are unsupported or disabled.
/// # Panics
/// Panics outside an application context.
#[track_caller]
pub fn connection(name: &str) -> Result<AnyConnection> {
    manager().connection(name)
}

/// Get the default connection from the application context, without opening it.
///
/// # Errors
/// Fails when the default is undefined or its source uses another backend.
/// # Panics
/// Panics outside an application context.
#[track_caller]
pub fn default_connection_for<DB: Backend>() -> Result<Connection<DB>> {
    default_connection()?.typed()
}

/// Get a named connection from the application context, without opening it.
///
/// # Errors
/// Fails when the name is undefined or its source uses another backend.
/// # Panics
/// Panics outside an application context.
#[track_caller]
pub fn connection_for<DB: Backend>(name: &str) -> Result<Connection<DB>> {
    connection(name)?.typed()
}

/// Begin a writer transaction on the default connection.
///
/// # Errors
/// Fails on connection lookup, writer acquisition or transaction startup.
/// # Panics
/// Panics outside an application context.
#[track_caller]
pub fn begin() -> impl Future<Output = Result<AnyTransaction<'static>>> {
    let connection = default_connection();
    async move { connection?.begin().await }
}

/// Run a callback in a writer transaction on the default connection.
/// Commit when the callback succeeds, and roll back when it returns an error.
///
/// The transaction runs one statement at a time, so queries started together with `join!` take turns
/// on its connection. While one `join!` branch runs a nested transaction, queries from the other
/// branches fail, because they would otherwise run inside its savepoint. When a query is canceled
/// before the database answers, such as by a timeout, it may or may not have run, so the transaction
/// rejects further queries and rolls back.
///
/// # Errors
/// Returns connection lookup, startup, callback, commit, rollback or deferred callback failures.
/// # Panics
/// Panics outside an application context.
///
/// ```no_run
/// # async fn example() -> laravel::Result<()> {
/// use laravel::db;
///
/// let order_id = db::transaction(async |tx| {
///     let order = db::query!(tx, "INSERT INTO orders (total) VALUES (100)").insert().await?;
///     db::query!(tx, "INSERT INTO audits (subject) VALUES ('order')").insert().await?;
///     Ok(order.last_insert_id()?)
/// })
/// .await?;
/// # Ok(()) }
/// ```
#[track_caller]
pub fn transaction<T, F>(callback: F) -> impl Future<Output = Result<T>>
where
    F: AsyncFnOnce(&mut AnyTransaction<'_>) -> Result<T>,
{
    let connection = default_connection();
    async move { connection?.transaction(callback).await }
}

/// Retry a complete transaction on the default connection after a classified concurrency failure.
/// See [`AnyConnection::transaction_with_attempts`] for the retry rules.
///
/// # Errors
/// Returns connection lookup failures, invalid attempt counts, exhaustion or non-retryable errors.
/// # Panics
/// Panics outside an application context.
#[track_caller]
pub fn transaction_with_attempts<T, F>(attempts: u32, callback: F) -> impl Future<Output = Result<T>>
where
    F: AsyncFnOnce(&mut AnyTransaction<'_>) -> Result<T> + Clone,
{
    let connection = default_connection();
    async move { connection?.transaction_with_attempts(attempts, callback).await }
}

/// Call `callback` after each successful managed query on every connection.
/// The callback receives redacted binding values by default.
///
/// # Panics
/// Panics outside an application context, or when the manager isn't registered.
///
/// ```no_run
/// laravel::db::listen(|query| {
///     tracing::debug!(connection = %query.connection, sql = %query.sql, elapsed = ?query.elapsed);
/// });
/// ```
#[track_caller]
pub fn listen(callback: impl Fn(&QueryInfo) + Send + Sync + 'static) {
    manager().listen(callback);
}

/// Run a future with a task-local default connection in the application context.
/// See [`DatabaseManager::using_connection`] for inheritance and restoration behavior.
///
/// # Panics
/// Panics outside an application context, or when the manager isn't registered.
///
/// ```no_run
/// # async fn example() {
/// laravel::db::using_connection("reporting", async {
///     assert_eq!(laravel::db::manager().default_connection_name(), "reporting");
/// }).await;
/// # }
/// ```
pub async fn using_connection<F: Future>(name: impl Into<String>, future: F) -> F::Output {
    manager().using_connection(name, future).await
}

pub(crate) struct DatabaseServiceProvider;

impl ServiceProvider for DatabaseServiceProvider {
    fn register(&self, app: &mut Registrar) {
        app.instance(DatabaseManager::new(
            &app.config().database,
            &app.config().app.base_path,
        ));
    }

    async fn boot(&self, app: &crate::container::Container) -> Result<()> {
        if app.built::<migrations::refresh::RefreshDatabase>().is_none() {
            return Ok(());
        }
        let manager = app.resolve::<DatabaseManager>().await?;
        let migrations = app.resolve::<Migrations>().await?;
        migrations::refresh::refresh(&manager, &migrations).await
    }
}
