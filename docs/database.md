# Database

- [Introduction](#introduction)
    - [Drivers](#drivers)
- [Configuration](#configuration)
    - [Typed options and session policy](#typed-options-and-session-policy)
- [Read and write connections](#read-and-write-connections)
- [Running queries](#raw-queries)
    - [Running a select query](#running-a-select-query)
    - [Running insert, update, and delete statements](#running-insert-update-and-delete-statements)
    - [Binding values](#captured-bindings)
    - [Choosing a connection](#driver-neutral-connections)
    - [Mapping rows to structs](#mapping-rows-to-structs)
    - [Inserts and returning writes](#typed-and-bulk-returning-writes)
    - [JSON, collections, and identifiers](#json-collections-and-identifiers)
    - [Enums and IP addresses](#enums-and-ip-addresses)
    - [Dates, timestamps, and decimals](#dates-timestamps-and-decimals)
    - [Typed access](#typed-access)
    - [Explicit bindings](#explicit-bindings)
    - [Scalars, streaming, and multiple results](#scalars-streaming-and-multiple-results)
    - [Metadata, errors, and escaping](#metadata-errors-and-escaping)
- [Query diagnostics](#query-diagnostics)
- [Lost-connection recovery](#lost-connection-recovery)
- [Transactions](#transactions)
    - [Cursors in transactions](#cursors-in-transactions)
    - [Retrying concurrency failures](#retrying-concurrency-failures)
    - [After-commit work](#after-commit-work-from-business-logic)
- [Laziness and dynamic connections](#laziness-and-dynamic-connections)
    - [Scoped default connections](#scoped-default-connections)
- [Native SQLx access](#native-sqlx-access)

<a name="introduction"></a>
## Introduction

Laravel Omega lets you work with your database in the SQL you already know. The `db::query!` macro binds your variables safely, and named connections built on [SQLx](https://github.com/launchbadge/sqlx) take care of read replicas, transactions, and after-commit work for you.

There's no query builder or ORM yet, so you write SQL yourself and map rows into plain Rust structs. To create and change tables, write [migrations](migrations.md).

<a name="drivers"></a>
### Drivers

Each driver is a Cargo feature on `laravel-omega`. A connection URL's scheme picks the driver:

| Feature | Driver | URL schemes |
| --- | --- | --- |
| `database-postgres` | PostgreSQL | `postgres://`, `postgresql://` |
| `database-sqlite` | SQLite | `sqlite:` |
| `database-mysql` | MySQL and MariaDB | `mysql://`, `mariadb://` |

No driver is on by default. The skeleton enables `database-postgres`. To add a driver, list its feature in `Cargo.toml`:

```toml
[dependencies]
laravel-omega = { path = "../omega-framework", features = ["database-postgres", "database-sqlite"] }
```

Without a driver feature, the `laravel::db` module doesn't exist. The `database` session driver then stops the application at startup, and the `database` cache store and queue connection return an error on first use. Laravel Omega re-exports SQLx as `laravel::db::sqlx`.

<a name="configuration"></a>
## Configuration

Database settings live in `src/config/database.rs`. The skeleton defines one connection, named `postgres`. `DB_CONNECTION` chooses the default connection, and the skeleton's `.env.example` sets it to `postgres`. `DATABASE_URL` replaces the default connection's URL and keeps its other settings. If the config file doesn't define that connection, `DATABASE_URL` defines it:

```ini
DB_CONNECTION=postgres
DATABASE_URL=postgres://postgres@127.0.0.1/laravel
```

To use SQLite instead, replace `database-postgres` with `database-sqlite` in `Cargo.toml`, then set both variables:

```ini
DB_CONNECTION=sqlite
DATABASE_URL=sqlite://storage/app/database.sqlite?mode=rwc
```

`config.database.default` holds a connection name, not a driver. You can define any number of connections, each described by a URL:

```rust
use laravel::config::Env;
use laravel::config::database::{ConnectionConfig, Database};

pub fn config(env: &Env) -> Database {
    let mut database = Database::from_env(env);

    database.add_connection("reporting", ConnectionConfig::new("sqlite://storage/app/reporting.sqlite?mode=rwc"));

    database
}
```

`add_connection` replaces any connection with the same name, and `database.connections` is an ordinary map.

SQLite paths resolve against the application's base path, not the working directory. `mode=rwc` creates a missing database file on first use, but its parent directory must already exist. For an isolated in-memory database, use `sqlite::memory:` with `max_connections = 1`. In-memory data lives only as long as its physical connection, so for long-running tests, also set `idle_timeout` and `max_lifetime` to `None`.

Each connection has these pool settings:

| Setting | Default |
| --- | --- |
| `max_connections` | 5 |
| `acquire_timeout` | 30 seconds |
| `idle_timeout` | 10 minutes |
| `max_lifetime` | 30 minutes |

Debug output redacts each connection's source, which may contain credentials, along with its initialization SQL.

<a name="typed-options-and-session-policy"></a>
### Typed options and session policy

For credentials, TLS, sockets, timeouts, or other driver-specific settings, use SQLx's typed builders instead of a URL:

```rust
use laravel::config::database::ConnectionConfig;
use laravel::db::sqlx::{postgres::PgConnectOptions, mysql::MySqlConnectOptions};

let postgres = ConnectionConfig::postgres(
    PgConnectOptions::new().host("primary").username("app").database("app")
).initialize("SET TIME ZONE 'UTC'")
 .initialize("SET search_path TO public");

let mysql = ConnectionConfig::mysql(
    MySqlConnectOptions::new().host("primary").username("app").database("app")
        .charset("utf8mb4")
).initialize("SET time_zone = '+00:00'");

let sqlite = ConnectionConfig::new("sqlite://storage/app/database.sqlite?mode=rwc")
    .initialize("PRAGMA foreign_keys = ON");
```

`ConnectionConfig::sqlite(SqliteConnectOptions)` works the same way for SQLite settings such as journal mode and busy timeout. A connection's `source` is `Source::Url`, `Source::Sqlite`, `Source::Postgres`, or `Source::MySql`, and you can swap only the source of an existing definition.

`initialize` runs trusted SQL, in order, on every newly opened physical connection, including reconnects, but not on ordinary checkouts. If it fails, the pool never hands out that connection. Wrap dynamically built initialization SQL in `AssertSqlSafe`.

Laravel Omega keeps SQLx's defaults for SQL modes, isolation level, timezone, and SQLite pragmas. For example, SQLite foreign keys stay off unless you enable them as shown above.

<a name="read-and-write-connections"></a>
## Read and write connections

To send `SELECT` statements to read replicas and writes to your primary database, give a connection a writer and any number of reader hosts:

```rust
use laravel::config::database::{ConnectionConfig, Endpoint};

let mut primary = ConnectionConfig::new("postgres://app:password@primary/app");
primary.write = Some(Endpoint::hosts(["primary", "standby"]));
primary.read = Some(Endpoint::hosts(["replica-1", "replica-2"]));
primary.sticky = true;
config.database.add_connection("primary", primary);
```

Host overrides keep the source's port, database, credentials, and options. To change any of those, use `Endpoint::new(url)` instead. SQLite supports separate URL endpoints but not host overrides. With `read: None`, everything uses the writer. Pool settings, including `max_connections` and `acquire_timeout`, and initialization SQL apply to each host's pool separately. With multiple hosts, Laravel Omega picks one at random and tries another if one fails to connect. An unavailable reader returns an error rather than falling back to the writer.

Laravel Omega never parses your SQL, so routing follows the query method you call:

| Operation | Destination | Marks records modified |
| --- | --- | --- |
| `select`, `select_one`, `scalar`, `cursor`, result-set reads | Reader | Never |
| `statement`, `insert` | Writer | Before execution, even if it fails or affects no rows |
| `update`, `delete` | Writer | After success, when rows were affected |
| `unprepared` | Writer | After success |
| Queries in a transaction, through `tx` or joined | Its writer | Same as above |

Reads use the writer when you force it, or when the connection is `sticky` and the current scope has modified records. Each HTTP request, console command, and `Application::scope` starts with fresh state. Rolling back a transaction doesn't clear the modified state. Outside an application context, reads always use the writer.

> [!WARNING]
> A read running concurrently with a write has no read-after-write guarantee. Await the write first so sticky routing can take effect.

To force a single read onto the writer, such as a locking read or a write that returns rows, call `use_write_connection`:

```rust
let row = connection.query("SELECT * FROM users WHERE id = $1 FOR UPDATE")
    .bind(42_i64).use_write_connection().select_one().await?;

let row = connection.query("INSERT INTO users (name) VALUES ($1) RETURNING id")
    .bind("Taylor").use_write_connection().select_one().await?;
connection.set_record_modification_state(true);
```

A `select` never marks records modified, even with `RETURNING`, so the example sets the state itself. The [returning-write methods](#typed-and-bulk-returning-writes) do this for you. For a lock that outlives the query, run the locking read through a transaction. To send every read in the current scope to the writer:

```rust
connection.use_write_connection_when_reading(true);
let users = connection.query("SELECT * FROM users").select().await?;
connection.use_write_connection_when_reading(false);
```

Passing `false` removes only your override. `has_modified_records()` inspects the current state, and `set_record_modification_state(false)` clears it. These setters require an application context. If you catch a write error and then read to check what happened, force the writer explicitly, because a failed write may not have marked records modified.

<a name="raw-queries"></a>
## Running queries

Run queries with the `db::query!` macro. Write your SQL as usual and wrap any Rust variable in braces. The macro binds each one as a query parameter, so your variables can't inject SQL:

```rust
use laravel::db;

let email = "taylor@example.com";

let user = db::query!("SELECT id, name FROM users WHERE email = {email}")
    .select_one()
    .await?;
```

<a name="running-a-select-query"></a>
### Running a select query

`select` returns every matching row, and `select_one` returns the first, if there is one. Read a row's columns with `try_get`, by name or by zero-based index:

```rust
let active = true;

let users = db::query!("SELECT id, name FROM users WHERE active = {active}")
    .select()
    .await?;

for user in users {
    let name: String = user.try_get("name")?;
}
```

To get rows as structs, see [Mapping rows to structs](#mapping-rows-to-structs). To get a single value, such as a count, use [`scalar`](#scalars-streaming-and-multiple-results).

<a name="running-insert-update-and-delete-statements"></a>
### Running insert, update, and delete statements

The `insert`, `update`, and `delete` methods run a write. `update` and `delete` return the number of rows affected:

```rust
let (name, email) = ("Taylor", "taylor@example.com");

db::query!("INSERT INTO users (name, email) VALUES ({name}, {email})")
    .insert()
    .await?;

let updated = db::query!("UPDATE users SET votes = 100 WHERE name = {name}")
    .update()
    .await?;

let deleted = db::query!("DELETE FROM users WHERE votes < 10").delete().await?;
```

To get the new row's ID or other columns back, see [Inserts and returning writes](#typed-and-bulk-returning-writes). For statements that return nothing, such as `DROP TABLE`, use `statement`:

```rust
db::query!("DROP TABLE users").statement().await?;
```

<a name="captured-bindings"></a>
### Binding values

You can capture variables and field paths, such as `{email}`, `{user.id}`, `{user.profile.email}`, and `{pair.0}`. The macro borrows captures, so you can still use your variables afterward. To match against a list, spread a vector, array, or slice with `{...name}`, which expands to one parameter per item:

```rust
let roles = vec!["admin", "editor"];

let users = db::query!("SELECT * FROM users WHERE role IN ({...roles})")
    .select()
    .await?;
```

An empty list returns an error without running the query, including for `NOT IN`. The macro accepts only plain variables and field paths. Method calls, indexing, arithmetic, and SQL fragments don't compile, so compute a value into a variable first. A few more rules:

- Place captures outside SQL quotes and comments, and escape literal braces as `{{` and `}}`.
- Don't mix captures with manual `?` or `$1` parameters.
- The macro reads `#` as the start of a comment, except in PostgreSQL's `#>`, `#>>`, and `#-` JSON operators. For dialect-specific syntax the macro can't safely scan, such as PostgreSQL's `?` operators and its `#` XOR operator, use [explicit bindings](#explicit-bindings) instead.

<a name="bulk-row-expansion"></a>
#### Bulk row expansion

`{...users(name, email)}` expands a collection into comma-separated, parenthesized rows, binding each field as its own parameter:

```rust
struct NewUser {
    name: String,
    email: String,
}

let users: Vec<NewUser> = validated_users;
let inserted = db::query!(
    "INSERT INTO users (name, email) VALUES {...users(name, email)}"
).insert().await?;
let count = inserted.rows_affected();
```

This builds a single `INSERT`. Keep the column list explicit and put the expansion directly after `VALUES`, without extra parentheses. Nested fields such as `{...users(profile.email, status)}`, tuple fields such as `{...pairs(0, 1)}`, and collections on a field such as `{...batch.users(name, email)}` all work. An empty collection fails before acquiring a connection. The macro doesn't chunk, so split large collections yourself to stay within your database's parameter limits, and wrap the chunks in a transaction when they must commit together.

<a name="driver-neutral-connections"></a>
### Choosing a connection

Without a connection, `db::query!` runs on your default connection. To use another, pass it first. `db::default_connection()` returns the default connection, and `db::connection` returns one by name. A transaction works here too:

```rust
use laravel::db;

let reporting = db::connection("reporting")?;
let email = "taylor@example.com";

let user = db::query!(reporting, "SELECT id, email FROM users WHERE email = {email}")
    .select_one()
    .await?;

let mut transaction = db::default_connection()?.begin().await?;
db::query!(transaction, "UPDATE users SET active = true WHERE email = {email}").update().await?;
transaction.commit().await?;
```

Resolve connections when you run a query rather than at startup, so that [scoped defaults](#scoped-default-connections) apply. If the default connection isn't defined, the connection-free form returns that error when the query runs. Handlers and services can also inject `Inject<laravel::db::DatabaseManager>` and call `database.default_connection()`, `database.connection("reporting")`, or `database.connect(config)`. Code that holds the application, such as a `booted` hook, uses `app.resolve::<DatabaseManager>().await`.

Connections are driver-neutral. They return `AnyConnection`, `AnyQuery`, `AnyRow`, and `AnyQueryResult`, which have one variant for each enabled driver feature. A dependency can enable another driver, so a `match` on them needs a `_` arm. Laravel Omega doesn't translate SQL between databases, so use `connection.driver()` when you need dialect-specific SQL.

Driver-neutral queries bind and decode `bool`, signed and unsigned integers, `f32` and `f64`, strings, byte slices, and `Option<T>` of any of them, plus the types in the sections below. SQL NULL always decodes into `Option<T>`. Integer decoding checks the range rather than truncating. MySQL supports the full `u64` range, while PostgreSQL and SQLite reject unsigned values above `i64::MAX` before acquiring a connection. Native PostgreSQL arrays aren't supported. `len` and `column_names` inspect a row's metadata.

<a name="mapping-rows-to-structs"></a>
### Mapping rows to structs

To map rows into structs, derive `db::FromRow` and call `select_as` or `select_one_as`:

```rust
use laravel::db;

#[derive(Debug, db::FromRow)]
struct User {
    id: i64,
    #[db(rename = "email_address")]
    email: String,
    nickname: Option<String>,
}

let id = 42;
let user: Option<User> = db::query!(
    "SELECT id, email_address, nickname FROM users WHERE id = {id}"
).select_one_as().await?;

let users = db::query!("SELECT id, email_address, nickname FROM users")
    .select_as::<User>().await?;
```

Fields map by column name, so SQL aliases work too. Mapping ignores extra columns, while missing columns and incompatible values return errors. `Option<T>` accepts SQL NULL, not a missing column. The row struct doesn't need Serde derives. Use `#[db(json)]` to decode a JSON column into a field:

```rust
#[derive(db::FromRow)]
struct User {
    id: i64,
    #[db(json)]
    roles: Vec<String>,
}

let users = db::query!("SELECT id, roles FROM users").select_as::<User>().await?;
```

The field type must implement `serde::de::DeserializeOwned`, and `rename` combines with it: `#[db(rename = "permissions", json)]`. A `#[db(json)]` column must not be SQL NULL. An `Option<T>` field there accepts only the JSON value `null`. For a nullable column, use `#[db(json(nullable))]`:

```rust
#[derive(serde::Deserialize)]
struct Preferences { theme: String }

#[derive(db::FromRow)]
struct User {
    id: i64,
    #[db(json(nullable))]
    preferences: Option<Preferences>,
}
```

SQL NULL becomes `None`, and any other value decodes as JSON wrapped in `Some`. Write the `Option<T>` out explicitly rather than through a type alias.

`cursor_as::<User>()` streams mapped rows, stopping at the first error. For custom mapping, implement `db::FromRow::from_row(&db::AnyRow)` yourself. Native SQLx `query_as` uses SQLx's own `FromRow` trait, not this one.

<a name="typed-and-bulk-returning-writes"></a>
### Inserts and returning writes

`statement` and `insert` return completion metadata. `rows_affected()` gives the native count, and `last_insert_id()?` returns an `Option<i64>`. PostgreSQL always returns `None` there, so use `RETURNING` instead. On SQLite, rely on it only for insert results. When an insert returns values, use `insert_returning_id` or `insert_returning`:

```rust
let name = "Taylor";
let id: Option<i64> = db::query!("INSERT INTO users (name) VALUES ({name}) RETURNING id")
    .insert_returning_id().await?;
let user = db::query!("INSERT INTO users (name) VALUES ({name}) RETURNING id, name")
    .insert_returning().await?;
```

`insert_returning_id` returns the first integer ID and rejects NULL, non-integer, and multi-column results. `insert_returning` returns the first row, so you can decode UUIDs, timestamps, or any other columns. Write the `RETURNING` clause yourself on PostgreSQL and SQLite. On MySQL, `insert_returning_id` reads the auto-increment ID from an ordinary `INSERT` without `RETURNING`.

To map returned rows with `db::FromRow`, use the `_as` variants. Every write has first-row and all-rows variants:

```rust
#[derive(db::FromRow)]
struct User { id: i64, name: String }

let name = "Taylor";
let user: Option<User> = db::query!(
    "INSERT INTO users (name) VALUES ({name}) RETURNING id, name"
).insert_returning_as().await?;

let id = 42;
let user = db::query!(
    "UPDATE users SET name = {name} WHERE id = {id} RETURNING id, name"
).update_returning_as::<User>().await?;

let removed = db::query!("DELETE FROM users WHERE id = {id} RETURNING id, name")
    .delete_returning_as::<User>().await?;

let users = [("Taylor",), ("Jess",)];
let inserted = db::query!("INSERT INTO users (name) VALUES {...users(0)} RETURNING id, name")
    .insert_returning_all_as::<User>().await?;
```

| Operation | First mapped row | All mapped rows |
| --- | --- | --- |
| Insert | `insert_returning_as::<T>()` | `insert_returning_all_as::<T>()` |
| Update | `update_returning_as::<T>()` | `update_returning_all_as::<T>()` |
| Delete | `delete_returning_as::<T>()` | `delete_returning_all_as::<T>()` |

The first-row methods return `Option<T>`, and the all-row methods return `Vec<T>`. Without `_as`, they return rows instead. First-row methods don't limit how many records your SQL changes, and the database decides the order of returned rows.

These methods always use the writer and track modifications like `insert`, `update`, and `delete`. PostgreSQL and SQLite support `RETURNING` on all three statements, MariaDB supports it on `INSERT` and `DELETE`, and standard MySQL doesn't support it. Laravel Omega never emulates `RETURNING` with a follow-up query.

> [!WARNING]
> These methods decode rows after the write executes, so a decoding error doesn't undo the write. Use a transaction when a mapping failure must roll the write back.

<a name="json-collections-and-identifiers"></a>
### JSON, collections, and identifiers

On driver-neutral queries, `{roles}` binds a collection as a single JSON parameter, while `{...roles}` expands it into individual parameters. Byte vectors and slices stay binary. To store them as JSON instead, wrap them in `db::Json(bytes)`. Your own types opt into direct JSON binding with `#[derive(db::Json)]`:

```rust
use laravel::db;

#[derive(serde::Serialize, serde::Deserialize, db::Json)]
struct Preferences {
    theme: String,
    notifications: bool,
}

let preferences = Preferences { theme: "dark".into(), notifications: true };
let roles = vec!["admin", "editor"];
db::query!("INSERT INTO users (preferences, roles) VALUES ({preferences}, {roles})")
    .insert().await?;
let users = db::query!("SELECT * FROM users WHERE role IN ({...roles})")
    .select().await?;
let row = db::query!("SELECT preferences, roles FROM users LIMIT 1")
    .select_one().await?.unwrap();
let preferences: db::Json<Preferences> = row.try_get("preferences")?;
let roles: serde_json::Value = row.try_get("roles")?;
```

For any other serializable value, use `db::Json(value)` or `db::Value::json(&value)`. PostgreSQL and MySQL store JSON as native JSON, and SQLite stores it as text. Serialization errors return before the query acquires a connection. Keep JSON `null` and SQL NULL apart. `serde_json::Value::Null` and `db::Json(None::<i64>)` are JSON `null`, while `None::<db::Json<i64>>` is SQL NULL.

For UUIDs and ULIDs, add `uuid = "1"` or `ulid = "1"` to your dependencies, with their `serde` or generation features, such as `v4`, if you need them. `uuid::Uuid` binds as a native UUID on PostgreSQL and as text elsewhere. `ulid::Ulid` always binds as text. Both work in captures and list expansions, and decode with `row.try_get::<uuid::Uuid>("id")`. Binary UUID columns need [typed access](#typed-access).

<a name="enums-and-ip-addresses"></a>
### Enums and IP addresses

To store a fieldless enum as text, derive `db::Enum`:

```rust
use laravel::db;

#[derive(serde::Serialize, serde::Deserialize, db::Enum)]
#[serde(rename_all = "snake_case")]
enum Status {
    PendingReview,
    #[serde(rename = "enabled", alias = "old-active")]
    Active,
}

let status = Status::Active;
let ip: std::net::IpAddr = "2001:db8::42".parse()?;
db::query!("INSERT INTO users (status, ip) VALUES ({status}, {ip})")
    .insert().await?;
let row = db::query!("SELECT status, ip FROM users LIMIT 1")
    .select_one().await?.unwrap();
let status: Status = row.try_get("status")?;
let ip: std::net::IpAddr = row.try_get("ip")?;
```

This stores `enabled`, not the JSON string `"enabled"`. Serde's renames and aliases apply in both directions, and unknown strings fail to decode. The derive rejects variants with data at compile time. For structured enum representations, use `db::Json` instead.

`IpAddr`, `Ipv4Addr`, and `Ipv6Addr` bind and decode as text, so store them in `TEXT` or `VARCHAR` columns. There are no native PostgreSQL `inet` and `cidr` codecs, but you can write `CAST({ip} AS inet)` and select `ip::text`. Enums and IP addresses also work in validated request structs, `Option<T>` values, and `{...values}` expansions.

<a name="dates-timestamps-and-decimals"></a>
### Dates, timestamps, and decimals

Dates and times use the Jiff types in [`laravel::time`](time.md), and exact decimals use `laravel::numeric::Decimal`:

```rust
use laravel::{db, numeric::Decimal, time::{Timestamp, civil::Date}};

let birthday: Date = "1990-04-17".parse()?;
let created_at: Timestamp = "2026-10-11T15:30:00Z".parse()?;
let balance: Decimal = "12345678901234567890.123456789".parse()?;

db::query!("INSERT INTO users (birthday, created_at, balance) VALUES ({birthday}, {created_at}, {balance})")
    .insert().await?;

let user = db::query!("SELECT birthday, created_at, balance FROM users LIMIT 1")
    .select_one().await?.unwrap();
let birthday: Option<Date> = user.try_get("birthday")?;
let created_at: Timestamp = user.try_get("created_at")?;
let balance: Decimal = user.try_get("balance")?;
```

| Rust value | Meaning | PostgreSQL | MySQL | SQLite |
| --- | --- | --- | --- | --- |
| `time::civil::Date` | Calendar date | `DATE` | `DATE` | Date text |
| `time::civil::Time` | Time of day, not a duration | `TIME` | `TIME`, within the time-of-day range | Time text |
| `time::civil::DateTime` | Local date-time, no timezone | `TIMESTAMP` | `DATETIME` | Date-time text |
| `time::Timestamp` | An instant, normalized to UTC | `TIMESTAMPTZ` | `TIMESTAMP`, or UTC-valued `DATETIME` | RFC 3339 text |
| `numeric::Decimal` | Arbitrary-precision decimal, a `BigDecimal` | `NUMERIC` or `DECIMAL` | `DECIMAL` | TEXT-affinity column |

Invalid or out-of-range values return errors rather than wrapping. Also note:

- Timestamps preserve the instant, not the timezone it was displayed in.
- On MySQL, timestamps need a UTC session. SQLx sets `time_zone = '+00:00'` by default, so don't override it when using `Timestamp`.
- PostgreSQL and MySQL truncate below microseconds, so choose fractional column precision explicitly, such as `DATETIME(6)`. SQLite's text format keeps nanoseconds.
- Decimals never pass through a float. Parse them from strings. The database still rounds them to a column's declared scale.

> [!WARNING]
> SQLite has no exact decimal type. Store decimals in a `TEXT` column, because `NUMERIC` and `DECIMAL` columns can convert them to a lossy `REAL` without warning. Decimal decoding rejects `REAL` and `INTEGER` values. Text sorts lexically, so do arithmetic in Rust or use a database with native decimals. Native SQLx access on SQLite uses `sqlx::types::Text<Decimal>`.

`Decimal` works without database features, so validated request structs can use it directly. `Valid<T>` accepts form strings and JSON numbers or strings without rounding through `f64`, and you can bind a field such as `{input.amount}` directly. Decimals serialize to JSON as strings. See [Decimal places and multiples](validation.md#decimal-places-and-multiples) for the `decimal` rule and the cases where quoted decimal strings are required.

<a name="typed-access"></a>
### Typed access

For SQLx's native types, ask for a typed connection with `db::default_connection_for::<Postgres>()` or `db::connection_for::<Postgres>("reporting")`. The manager has matching `default_connection_for`, `connection_for`, and `connect_for` methods. You can also convert a neutral handle, which shares its pools and routing state:

```rust
let connection = db::default_connection()?;
let postgres = connection.typed::<Postgres>()?; // Errors on a driver mismatch.
let pool = postgres.pool().await?; // Native SQLx escape hatch.
```

<a name="explicit-bindings"></a>
### Explicit bindings

Typed connections bind values with `bind`, keeping SQLx's native value and row types available:

```rust
use laravel::db::{self, sqlx::{Row, Sqlite}};

async fn active_users() -> laravel::Result<Vec<String>> {
    let connection = db::default_connection_for::<Sqlite>()?;
    let rows = connection.query("SELECT name FROM users WHERE active = ?")
        .bind(true)
        .select()
        .await?;

    rows.into_iter().map(|row| Ok(row.try_get("name")?)).collect()
}
```

SQLite and MySQL use `?` placeholders, while PostgreSQL uses `$1`, `$2`, and so on. You can't bind identifiers as values. SQLx accepts SQL literals directly. Check dynamically built SQL for injection, then wrap it in `sqlx::AssertSqlSafe(...)`.

Typed queries run with `select`, `select_one`, `insert`, `update`, `delete`, and `statement`, as `db::query!` does. `select_one` returns an optional native row, such as `Option<SqliteRow>`. `update` and `delete` return the number of affected rows. `insert`, `statement`, and `unprepared` return SQLx's native query result, which on SQLite has `last_insert_rowid()`. Each connection caches its prepared statements. On PostgreSQL in particular, keep parameter types stable for the same SQL text, or the server may reject the cached statement.

<a name="scalars-streaming-and-multiple-results"></a>
### Scalars, streaming, and multiple results

```rust
let count = connection.query("SELECT COUNT(*) FROM users").scalar::<i64>().await?.unwrap_or(0);
let nullable: Option<Option<String>> = connection.query("SELECT NULL").scalar().await?;

use laravel::stream::TryStreamExt;
let mut cursor = connection.query("SELECT * FROM users ORDER BY id").cursor();
while let Some(row) = cursor.try_next().await? {
    // Process a native row without collecting the complete result.
}
drop(cursor);

connection.query("SELECT email FROM users").each(async |row| {
    let email: String = row.try_get("email")?;
    println!("{email}");
    Ok(())
}).await?;

let results = connection.query("CALL reporting_summary(?)")
    .bind(2026_i32).select_result_sets().await?;
for result in results {
    let rows = result.rows;
    let native_completion = result.result;
}
```

`scalar::<T>` reads the first column of the first row, which must be the only column. It returns `None` when there's no row. SQL NULL needs an optional type and returns `Some(None)`.

A cursor streams rows and holds its connection until it finishes or you drop it. `each` awaits a callback for each row in turn and stops at the first error. The connection stays checked out while your callback runs, so avoid slow external work there. Inside a transaction, cursors work differently, as [cursors in transactions](#cursors-in-transactions) explains. An `each` callback can read your variables and call services, but it can't change a variable outside it, such as pushing to a `Vec`. To collect rows, keep a running total, `break` early, or transform the stream, use `cursor`.

`select_result_sets` returns every result set a statement produces, such as from a stored procedure, and `unprepared_result_sets` does the same for unbound batches. Both count as reads, so force the writer and mark records modified yourself for calls with side effects.

<a name="metadata-errors-and-escaping"></a>
### Metadata, errors, and escaping

`connection.driver_name()` and `configuration()` inspect a handle without connecting, while `server_version().await` asks the writer. Query and acquisition errors carry the connection name and the location of the `db::query!` or `query` call, and query errors also carry the SQL and binding metadata. Match them with `error.is::<sqlx::Error>()`. `db::is_unique_violation(&error)` and `db::is_lost_connection(&error)` check native error codes.

Prefer bindings. When SQL can't accept a parameter, `connection.escape(value)` returns a driver-specific quoted literal for nulls, booleans, numbers, text, and bytes.

> [!WARNING]
> `escape` quotes values, not identifiers. Never use it for table or column names.

<a name="query-diagnostics"></a>
## Query diagnostics

`db::listen` observes executed queries on every connection. Register listeners in a `booted` hook or a service provider. To inspect queries before they run, call `before_executing` on the manager or on a single connection:

```rust
db::listen(|query| {
    tracing::debug!(connection = %query.connection, sql = %query.sql, elapsed = ?query.elapsed);
});
manager.before_executing(|query| {
    // Return an error to prevent acquisition and execution.
    Ok(())
});
```

Hooks are synchronous and can call back into the framework. Listeners see each successful query with its execution time, excluding the wait for a connection, and `query.location`, where your code built the query. There's no built-in query log or total query time, but you can collect both from a listener.

Bindings show their Rust type but redact their values. `.bind_visible(value)` opts a binding into its `Debug` representation. Literal SQL and database error messages can still contain secrets.

<a name="lost-connection-recovery"></a>
## Lost-connection recovery

Laravel Omega doesn't replay a query after a lost connection unless you opt in:

```rust
let count = connection.query("SELECT COUNT(*) FROM users")
    .retry_on_lost_connection().scalar::<i64>().await?.unwrap_or(0);
```

This replays the query once after reconnecting. Use it only for idempotent queries, because even a `SELECT` can call a function with side effects. Laravel Omega never replays transactions, cursors, or commits.

<a name="transactions"></a>
## Transactions

Transactions keep related writes together, and Laravel Omega handles the commit and rollback for you. `db::transaction` runs your closure in a transaction on the default connection's writer. It commits when the closure succeeds and rolls back when the closure returns an error:

```rust
use laravel::db;

let amount = 25_i64;
db::transaction(async |tx| {
    db::query!(tx, "UPDATE accounts SET balance = balance - {amount} WHERE id = 1").update().await?;
    db::query!(tx, "UPDATE accounts SET balance = balance + {amount} WHERE id = 2").update().await?;
    Ok(())
}).await?;
```

The async closure can borrow the transaction and your local variables across awaits, and it can return a value. To run a transaction on another connection, call `transaction` on that connection, such as `db::connection("reporting")?.transaction(..)`.

While the closure runs, every query on the transaction's connection runs in the transaction, whether or not it goes through `tx`. A service, helper, or listener can use `db::query!` without a connection and still see the transaction's uncommitted rows, and its writes roll back with the transaction:

```rust
async fn find_by_email(email: &str) -> laravel::Result<Option<User>> {
    db::query!("SELECT id, email FROM users WHERE email = {email}").select_one_as().await
}

db::transaction(async |tx| {
    db::query!(tx, "INSERT INTO users (email) VALUES ({email})").insert().await?;
    let user = find_by_email(&email).await?.or_abort(500)?; // Sees the new row.
    Ok(user)
}).await?;
```

The same applies to the [`unique` and `exists` validation rules](validation.md#database-records), user providers, listeners you dispatch and await, and the database cache, session, and queue stores. Queries on other connections use their own pools. `QueryInfo::joined_transaction` tells a [query listener](#query-diagnostics) whether a query joined a transaction rather than going through `tx`.

Passing `tx` still works, and it shows a reader where the query runs. Use it for queries that belong to the transaction by design, and let joining cover code that doesn't know about the transaction.

A transaction has one database connection, which runs one statement at a time. Queries that `join!` starts inside a transaction take turns on it, so they don't run in parallel. The connection isn't locked while your code runs between statements.

`task::spawn` copies the transaction into the new task, but a query there fails with an error, because the task could outlive the transaction and its queries would run inside or outside it depending on timing. Await the work inside the transaction, spawn it after the transaction, or use `task::background` to run it outside. Background tasks and [after-commit work](#after-commit-work-from-business-logic) never run in the transaction.

To run a query beside the transaction instead, call `outside_transaction()` on the connection. The query uses another pooled connection. It doesn't see the transaction's uncommitted rows, and a rollback doesn't undo it. It also waits for rows the transaction has locked, and on SQLite every write waits, because SQLite allows one writer at a time:

```rust
db::transaction(async |tx| {
    let audit = db::default_connection()?.outside_transaction();
    audit.query("INSERT INTO audits (action) VALUES ('attempt')").insert().await?; // Kept after a rollback.
    db::query!(tx, "UPDATE accounts SET balance = balance - 10 WHERE id = 1").update().await?;
    Ok(())
}).await?;
```

On PostgreSQL and MySQL, database cache locks run outside the transaction, so other processes see a lock as soon as you acquire it, and a rollback doesn't release it. On SQLite they join it, as [the cache guide](cache.md#atomic-locks) explains.

Calling `db::transaction` or `begin` on the same connection inside the closure creates a savepoint. It's released when its closure succeeds and rolled back when it fails, while the outer transaction carries on. A service can wrap its writes in `db::transaction` and work both on its own and inside a caller's transaction. Calling `transaction` or `begin` on another connection starts a separate transaction with its own commit.

While a savepoint's closure runs, every other query in the transaction must wait for it, because the query would otherwise run inside the savepoint and roll back with it. Code running concurrently in another `join!` branch can't wait, so its queries and nested transactions on the connection return an error that names `join!`. Run work that uses a nested transaction one step at a time. A savepoint from `begin` that you use without a closure has no such boundary: every query in the task joins it until it finishes, so in concurrent code, prefer the closure form.

Joining applies inside `transaction` closures and `tx.scope`. A query beside a transaction from `db::begin` or `begin`, outside `tx.scope`, runs on another pooled connection.

<a name="cursors-in-transactions"></a>
### Cursors in transactions

On PostgreSQL, a cursor or `each` inside a transaction leaves the transaction's connection free between batches of rows, so its callback can run other queries in the transaction:

```rust
db::transaction(async |tx| {
    db::query!(tx, "SELECT id FROM orders WHERE status = 'pending'").each(async |row| {
        let id: i64 = row.try_get("id")?;
        db::query!("INSERT INTO order_audits (order_id) VALUES ({id})").insert().await?;
        Ok(())
    }).await
}).await?;
```

How the rows arrive depends on the database:

- PostgreSQL declares a server-side cursor and fetches 1000 rows at a time. The cursor reads the transaction's data as it was when the cursor opened, so it doesn't see later writes, including the callback's. A cursor keeps working when a nested transaction inside its callback rolls back. A cursor opened in a nested transaction ends with that nested transaction, so read it before the nested transaction finishes.
- MySQL and SQLite stream the rows on the transaction's connection and hold it until the cursor finishes or you drop it. So do PostgreSQL statements that can't have a server-side cursor, such as a `WITH` query that writes. Any other query in the transaction meanwhile, including one in the callback, returns an error rather than waiting for the cursor forever.

On every database, memory stays bounded. When the callback needs to query on MySQL or SQLite, read the rows with `select()` first if they fit in memory, or page through them by key, such as `WHERE id > {last} ORDER BY id LIMIT 1000`.

Outside a transaction, a cursor streams from its own pooled connection on every database.

To manage a transaction yourself, call `db::begin`, or `begin` on a connection. Calling `begin` on a transaction creates a savepoint:

```rust
let mut transaction = db::begin().await?;
transaction.query("INSERT INTO notes (body) VALUES (?)")
    .bind("Keep this note").insert().await?;

let mut savepoint = transaction.begin().await?;
savepoint.query("INSERT INTO notes (body) VALUES (?)")
    .bind("Discard this note").insert().await?;
savepoint.rollback().await?;

transaction.commit().await?;
```

Dropping an unfinished transaction rolls it back. Committing a savepoint releases it, and only the outermost commit makes data durable. `transaction.level()` returns the nesting level, and `before_starting_transaction` on the manager or a connection installs a guard that runs before each `BEGIN` or savepoint.

After a failure that leaves a transaction's state uncertain, Laravel Omega rejects further queries and commits on it, even if you caught the original error. That includes a query canceled before the database answered, such as by a timeout, because it may or may not have run. Roll back and start again. A PostgreSQL statement error fails only the transaction level it ran in, so rolling back a failed savepoint, or a nested `db::transaction` closure, leaves the outer transaction usable. Because more code can reach a transaction through joining, a timeout around a helper inside a transaction can also discard it. The database keeps running a canceled statement until it finishes, so the transaction's locks stay held until then. Other writers to those rows wait, and on SQLite, every other write waits. Run schema changes outside transactions, because some statements, such as MySQL DDL, commit implicitly.

<a name="retrying-concurrency-failures"></a>
### Retrying concurrency failures

`transaction_with_attempts` retries the closure when the database reports a deadlock or similar conflict:

```rust
db::transaction_with_attempts(3, async |tx| {
    db::query!(tx, "UPDATE accounts SET balance = balance + 1 WHERE id = 42").update().await?;
    Ok(())
}).await?;
```

The number counts total attempts, including the first. Each attempt runs a fresh copy of the closure, so it must be `Clone`. It can borrow local variables but not mutate them, so count attempts with an atomic such as `AtomicUsize`. Inside another connection's transaction closure, `transaction_with_attempts` begins a separate transaction and retries it. Inside a transaction on the same connection, it runs the closure once in a savepoint, because a deadlock aborts the whole transaction, so only the outermost transaction can retry. There's no backoff between attempts. Retries cover these errors:

- PostgreSQL serialization failures and deadlocks, with codes `40001` and `40P01`.
- MySQL and MariaDB deadlocks and lock wait timeouts, with codes `1213` and `1205`.
- SQLite's `BUSY` and `LOCKED` errors.

Constraint violations, lost connections, and your own errors don't trigger a retry. Each failed attempt rolls back and discards its after-commit callbacks. Keep other side effects out of a retryable body, or make them idempotent, and register follow-up work with `after_commit`.

<a name="after-commit-work-from-business-logic"></a>
### After-commit work

To send an email or notify another service only once your data is committed, register the work with `db::after_commit`. It works from anywhere inside a transaction, without passing the transaction around:

```rust
async fn announce_order(order_id: i64) -> laravel::Result<()> {
    laravel::db::after_commit(async move || {
        tracing::info!(order_id, "Order committed");
        Ok(())
    }).await
}

db::transaction(async |tx| {
    db::query!(tx, "INSERT INTO orders (id) VALUES (42)").insert().await?;
    announce_order(42).await?;
    Ok(())
}).await?;
```

With no transaction in progress, the callback runs immediately. The transaction helpers set this up for you. With a manual transaction, register directly with `tx.after_commit(...)`, or wrap business logic in `tx.scope` so `db::after_commit` can find it:

```rust
let mut tx = connection.begin().await?;
tx.scope(async |tx| {
    tx.query("INSERT INTO orders (id) VALUES (?)").bind(43_i64).insert().await?;
    announce_order(43).await?;
    Ok(())
}).await?;
tx.after_commit(async || Ok(())).await?;
tx.commit().await?;
```

While a savepoint is open, `db::after_commit` registers with it, even outside its `scope`. That work waits for the outermost commit, and Laravel Omega discards it if the savepoint, or any transaction around it, rolls back. Callbacks run in registration order, with a savepoint's callbacks before its parent's.

`db::after_commit` and held events belong to the innermost transaction whose closure or `scope` is running, or to its open savepoint, whatever its connection. A transaction you begin on another connection inside a transaction's closure commits on its own, so its callbacks run when it commits, whatever happens to the outer transaction:

```rust
connection.transaction(async |tx| {
    tx.query("INSERT INTO orders (id) VALUES (?)").bind(44_i64).insert().await?;
    db::connection("audit")?.transaction(async |audit| {
        audit.query("INSERT INTO entries (order_id) VALUES (?)").bind(44_i64).insert().await?;
        // Runs when the audit transaction commits.
        announce_order(44).await
    }).await?;
    // Waits for the outer transaction again.
    announce_order(44).await
}).await?;
```

Callbacks run after the commit, once the connection is released, so they can query the committed data or start new transactions. They must be `Send + 'static`, so capture owned values. The first callback error or panic stops the rest and returns an `AfterCommitError`, but the data stays committed. The transaction helper or `commit` waits for the callbacks. If your code stops waiting once the outermost commit has begun, such as when a client disconnects, the commit and its callbacks still run to the end, so committed data never loses its callbacks. Graceful shutdown waits for them up to its deadline. They live in memory, so if the process exits or the shutdown deadline passes first, the rest are lost.

Work spawned with `task::spawn` or `task::spawn_blocking` registers its callbacks with the same transaction, but raw `tokio::spawn` tasks don't. Await any spawned work that registers callbacks before the transaction finishes. A callback that spawned work registers after the commit runs immediately, and one registered after a rollback returns an error. Spawned work can't query through the transaction, as [Transactions](#transactions) explains. `task::background` work never belongs to the transaction it starts in, so its callbacks run immediately, and it can begin transactions of its own on the same connection.

There's no callback for a rollback. A transaction's closure returns the error that rolled it back, so handle the failure where you call `db::transaction`.

To hold an event's listeners until commit, mark the event with [`#[event(after_commit)]`](events.md#dispatching-events-after-commit), or individual listeners with `#[listener(after_commit)]`.

<a name="laziness-and-dynamic-connections"></a>
## Laziness and dynamic connections

Booting the application, registering connections, and looking them up never open a database. The first query, acquisition, or transaction does, and that's when configuration and connectivity errors surface. An unused database never stops `route:list` or other commands from running, unless your own boot code queries it. You can register connections at runtime, such as from a `booted` callback:

```rust
use laravel::{Application, db::DatabaseManager};
use laravel::config::database::ConnectionConfig;

Application::configure().booted(async |app| {
    app.resolve::<DatabaseManager>().await?.add_connection(
        "reporting",
        ConnectionConfig::new("sqlite://storage/app/reporting.sqlite?mode=rwc"),
    );

    Ok(())
});
```

Providers can do the same in `boot`, and requests and commands can use `db::manager().add_connection(...)` or inject `DatabaseManager`. For a one-off connection that doesn't need a name, use `manager.connect_for::<Sqlite>(ConnectionConfig::new(...))` and keep the handle to reuse its pools. The manager also controls connection lifecycles:

| Method | Effect |
| --- | --- |
| `add_connection(name, config)` | Replaces the definition for future lookups. Existing handles keep their old config and pools, which close once those handles are dropped. |
| `manager.disconnect(name)` or `connection.disconnect()` | Retires the pools. They reopen lazily on next use. |
| `manager.reconnect(name)` | Refreshes the pools lazily, keeping the connection's identity. |
| `manager.purge(name)` | Gives future lookups a fresh identity and pools. Existing handles stay valid, and the old pools close once they're dropped. |
| `manager.remove_connection(name)` | Removes the definition. Existing handles stay valid, and its pools close once they're dropped. |
| `connection.close().await` | Closes the pools and waits for checked-out connections. |
| `manager.shutdown().await` | Permanently closes every pool the manager opened, apart from native pools that outlived their connection. |

These methods affect pools that the whole application shares, so don't use them for per-request cleanup. Don't await `close` while holding a transaction from the same connection, since it waits for you to release it.

A replaced, purged, or removed definition, or a one-off connection, closes its pools in the background once you drop the last handle, query, stream, or transaction. To close a definition's pools immediately, call `disconnect(name)` before replacing or removing it. Checked-out connections and transactions still finish, but native pool clones stop handing out connections. A native pool from `pool()` or `read_pool()` that outlives every handle to its connection becomes yours, and Laravel Omega no longer closes it, even at shutdown. To have Laravel Omega close it, keep the connection handle alongside it.

The server closes database pools during [graceful shutdown](console.md#stopping-gracefully), after requests and background work finish, and console commands close them when they end. If you run your own server or runtime, call `manager.shutdown()` after draining your work.

<a name="scoped-default-connections"></a>
### Scoped default connections

`manager.set_default_connection(name)` changes the default for the whole application. For per-request choices such as tenancy, use a named connection or a scoped override instead:

```rust
db::using_connection("tenant_42", async {
    let tenant = db::default_connection_for::<Sqlite>()?;
    tenant.query("SELECT 1").select().await?;
    Ok::<_, laravel::Error>(())
}).await?;
```

Overrides nest, and each one restores the previous default when it ends, even on cancellation or panic. Tasks spawned through the framework inherit them, but raw Tokio tasks don't. `manager.using_connection(name, future)` works outside an application context too. For introspection, the manager offers `default_connection`, `connection_names`, `configuration(name)`, `supported_drivers`, and `available_drivers`.

<a name="native-sqlx-access"></a>
## Native SQLx access

When you need something Laravel Omega doesn't wrap, such as `query_as`, `raw_sql`, or backend-specific features, use SQLx directly. `connection.pool().await?` returns the writer pool, `read_pool().await?` returns the pool the current scope would read from, and `connection.acquire().await?` checks out a writer connection. Inside a transaction, `acquire` fails, because the native connection would work outside the transaction. Call `tx.native().await?` instead, which locks the transaction's connection until you drop the guard, as in `query.execute(&mut *tx.native().await?)`. `native` belongs to a typed `Transaction`, so begin the transaction on a typed connection, such as `db::default_connection_for::<db::sqlx::Postgres>()?.transaction(..)`. A query that joins the transaction while the guard is alive fails rather than waiting for it.

Native queries bypass Laravel Omega's modification tracking, diagnostics, retries, and host failover. Call `set_record_modification_state(true)` after a native write if you rely on sticky reads. Inside a transaction, propagate native errors rather than catching them and continuing, and use Laravel Omega's transactions and savepoints rather than SQL `BEGIN` statements when you need after-commit callbacks. To use SQLx's compile-time query macros, enable SQLx's `macros` feature and manage their offline metadata yourself.
