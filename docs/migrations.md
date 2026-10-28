# Database: Migrations

- [Introduction](#introduction)
- [Writing migrations](#writing-migrations)
    - [Creating a migration](#creating-a-migration)
    - [Running a migration without a transaction](#running-a-migration-without-a-transaction)
    - [Supporting several databases](#supporting-several-databases)
    - [Changing a migration that has run](#changing-a-migration-that-has-run)
- [Registering migrations](#registering-migrations)
    - [Rebuilding after adding a migration](#rebuilding-after-adding-a-migration)
    - [Package migrations](#package-migrations)
- [Running migrations](#running-migrations)
    - [Creating a missing database](#creating-a-missing-database)
    - [Dropping all tables](#dropping-all-tables)
    - [Checking which migrations have run](#checking-which-migrations-have-run)
    - [Choosing a connection](#choosing-a-connection)
    - [Running migrations in production](#running-migrations-in-production)

<a name="introduction"></a>
## Introduction

Migrations are like version control for your database. Each migration is a Rust file that changes your schema with SQL, and every copy of your application applies the same changes in the same order. Laravel Omega records each migration it runs in a `migrations` table, so `migrate` only runs the ones a database hasn't seen. Migrations only run forward. To undo a change, you add a new migration.

Migrations compile into your application's binary. A deployed server runs `./app migrate --force` without your source files.

<a name="writing-migrations"></a>
## Writing migrations

A migration is a file in `database/migrations` with a public `migrate` function. Start the file name with a UTC timestamp, such as `2026_10_27_143000_create_posts_table.rs`. [`make:migration`](#creating-a-migration) adds the timestamp for you. Migrations run in file name order, and the name without `.rs` is the name Laravel Omega records:

```rust
// database/migrations/2026_10_27_143000_create_posts_table.rs
use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.query(r"
        CREATE TABLE posts (
            id BIGSERIAL PRIMARY KEY,
            user_id BIGINT NOT NULL REFERENCES users (id) ON DELETE CASCADE,
            title VARCHAR(255) NOT NULL,
            published_at TIMESTAMPTZ,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now()
        );

        CREATE INDEX posts_user_id_published_at_index ON posts (user_id, published_at);
    ").unprepared().await?;

    Ok(())
}
```

Migrations use the same [query API](database.md#running-queries) as the rest of your application. `unprepared` runs several statements in one call, and `db::query!` binds values when a migration fills in data. `migrate` runs inside your application, so `config()` and the container work too.

A migration that takes `&mut AnyTransaction<'_>` runs in a transaction. Laravel Omega writes the migration's row in the `migrations` table in the same transaction. If any statement fails, PostgreSQL and SQLite keep neither the schema changes nor the row, so you can fix the migration and run it again.

> [!WARNING]
> On MySQL, a DDL statement such as `CREATE TABLE` commits everything before it and ends the transaction, so every statement after it commits as it runs. A failed migration can leave those changes behind. Only a migration without DDL rolls back as a whole.

Queries join the transaction only when they run through `tx`. A query on the same connection that doesn't go through `tx`, such as a connection-free `db::query!` or one in a service you call, returns an error, as it does in any [transaction](database.md#transactions). Pass `tx` to the code you call.

<a name="creating-a-migration"></a>
### Creating a migration

`make:migration` creates an empty migration with the current UTC time in its name:

```shell
cargo run -- make:migration create_posts_table
```

```rust
// database/migrations/2026_10_27_143000_create_posts_table.rs
use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    Ok(())
}
```

`make:migration` converts the name to snake case, so `CreatePostsTable` also creates a file ending in `_create_posts_table.rs`. It never replaces an existing file. The new migration runs in a transaction. To run it [without one](#running-a-migration-without-a-transaction), change its parameter to `db: &AnyConnection`.

<a name="running-a-migration-without-a-transaction"></a>
### Running a migration without a transaction

Some statements can't run in a transaction, such as PostgreSQL's `CREATE INDEX CONCURRENTLY`. Others shouldn't, such as a backfill of millions of rows that should commit in chunks. To run a migration without a transaction, take `&AnyConnection` instead:

```rust
// database/migrations/2026_10_27_160000_index_posts_slug.rs
use laravel::db::AnyConnection;

pub async fn migrate(db: &AnyConnection) -> laravel::Result<()> {
    // A failed concurrent build leaves an invalid index behind, so drop it before trying again.
    db.query("DROP INDEX CONCURRENTLY IF EXISTS posts_slug_index").statement().await?;
    db.query("CREATE UNIQUE INDEX CONCURRENTLY posts_slug_index ON posts (slug)").statement().await?;

    Ok(())
}
```

Each statement commits on its own, and Laravel Omega records the migration once `migrate` returns `Ok`. If `migrate` fails partway, the statements that already ran stay, and the next `migrate` command runs the whole migration again. Write these migrations so they're safe to run twice, as the `IF EXISTS` above does.

<a name="supporting-several-databases"></a>
### Supporting several databases

Laravel Omega doesn't translate SQL between databases. If your application runs on more than one, match on the connection's driver:

```rust
use laravel::db::{AnyTransaction, Driver};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    let sql = match tx.driver() {
        Driver::Postgres => "CREATE TABLE tags (id BIGSERIAL PRIMARY KEY, name TEXT NOT NULL)",
        Driver::MySql => "CREATE TABLE tags (id BIGINT UNSIGNED AUTO_INCREMENT PRIMARY KEY, name TEXT NOT NULL)",
        Driver::Sqlite => "CREATE TABLE tags (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL)",
    };
    tx.query(sql).statement().await?;

    Ok(())
}
```

<a name="changing-a-migration-that-has-run"></a>
### Changing a migration that has run

Migrations only run forward. There's no `down` function and no command that rolls a migration back. To change or undo what a migration did, add a new migration. For example, to remove a column that an earlier migration added, write a migration that drops it:

```rust
// database/migrations/2026_11_02_090000_drop_posts_published_at.rs
use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.query("ALTER TABLE posts DROP COLUMN published_at").statement().await?;

    Ok(())
}
```

Don't edit a migration after another database, such as production, has run it. Laravel Omega records migrations by name, so that database never runs the edited version.

If only your development database has run the migration, you can edit it. Then rebuild the database with [`migrate:fresh`](#dropping-all-tables).

<a name="registering-migrations"></a>
## Registering migrations

The skeleton registers its `database/migrations` directory in `src/app.rs`:

```rust
Application::configure()
    .with_migrations(laravel::db::migrations!("database/migrations"))
```

`migrations!` reads the directory when your application compiles and includes each `.rs` file in it. Subdirectories are left out. It checks each migration's `migrate` function, so a missing `migrate` or a parameter of the wrong type is a compile error. A file that defines `up` or `down` is a compile error too, and the error says to rename `up` to `migrate` and delete `down`. Two migrations with the same name stop the application from starting.

<a name="rebuilding-after-adding-a-migration"></a>
### Rebuilding after adding a migration

Editing a migration rebuilds your application. Adding or deleting one doesn't on its own, because Cargo doesn't watch directories for macros. The skeleton's `build.rs` tells Cargo to watch the migrations directory:

```rust
// build.rs
fn main() {
    println!("cargo::rerun-if-changed=database/migrations");
}
```

If you move your migrations, change the path in both places.

<a name="package-migrations"></a>
### Package migrations

A package registers its migrations in its service provider's `register` hook. Applications run them along with their own, in name order:

```rust
fn register(&self, app: &mut Registrar) {
    app.migrations().add(laravel::db::migrations!("database/migrations"));
}
```

The package needs the same `build.rs` as the skeleton.

<a name="running-migrations"></a>
## Running migrations

To run every migration that hasn't run yet, use the `migrate` command:

```shell
cargo run -- migrate
```

`migrate` creates the `migrations` table the first time, then runs pending migrations in name order. It records each one with the same batch number, one higher than the previous run's, so `migrate:status` shows which run applied each migration.

If a migration fails, `migrate` stops and prints the database's error, along with the SQL that caused it. The migrations before it stay applied.

<a name="creating-a-missing-database"></a>
### Creating a missing database

If your PostgreSQL or MySQL connection names a database that doesn't exist yet, as on a new machine, `migrate` warns you and asks whether to create it. The answer defaults to **Yes**:

```text
▲ The database `laravel` doesn't exist on the `postgres` connection.
```

Laravel Omega creates the database with the connection's credentials, so its user needs permission to create databases. `--force` creates it without asking. With `--no-interaction` and without `--force`, `migrate` leaves the database missing and fails. For SQLite, add `?mode=rwc` to the connection URL, and the database file is created on first use.

<a name="dropping-all-tables"></a>
### Dropping all tables

`migrate:fresh` drops every table in the database, then runs every migration. Use it to rebuild a development database, such as after you edit a migration:

```shell
cargo run -- migrate:fresh
```

It drops tables that no migration created too, and foreign keys between tables don't stop it. On PostgreSQL, it drops the tables in every schema on the search path, along with views that depend on them. It leaves other views, sequences that no table owns, and types such as enums in place. Like `migrate`, it offers to create a missing database.

> [!WARNING]
> `migrate:fresh` deletes all of the database's data, not only the data your migrations manage.

<a name="checking-which-migrations-have-run"></a>
### Checking which migrations have run

`migrate:status` lists every migration with the batch it ran in:

```text
Migration                                  Batch
2026_09_01_120000_create_audits_table      1, not registered
2026_10_20_090000_create_teams_table       1
2026_10_21_110000_add_team_to_users        Pending, out of order
2026_10_27_143000_create_posts_table       2
2026_10_28_101500_create_comments_table    Pending
```

`Pending, out of order` marks a pending migration that's older than one that has already run, such as one merged from another branch. `migrate` still runs it. `not registered` marks a recorded migration that your application no longer includes.

<a name="choosing-a-connection"></a>
### Choosing a connection

Migrations run on the default connection. To run them on another, pass `--database` to any migration command:

```shell
cargo run -- migrate --database reporting
```

While the command runs, the connection you name is also the default. A migration that takes `&AnyConnection` can run connection-free `db::query!` calls, and they use that connection too.

<a name="running-migrations-in-production"></a>
### Running migrations in production

In production, `migrate` and `migrate:fresh` ask for confirmation. To run without the prompt, such as in a deploy script, pass `--force`:

```shell
./app migrate --force
```

Every server can run `migrate` as it starts. `migrate` and `migrate:fresh` hold a lock on the database while they run, so when several servers migrate at once, one runs the pending migrations and the others wait, then find nothing to migrate. On PostgreSQL the lock is an advisory lock, and on MySQL and MariaDB it's a named lock, held by a database session of its own. If the command stops or crashes, its session ends and releases the lock. On SQLite, `migrate` takes no lock. The `migrations` table records each migration once, so a second run that starts at the same time fails when it records a migration that already ran. A migration in a transaction then rolls back, but one that takes `&AnyConnection` has already made its changes.
