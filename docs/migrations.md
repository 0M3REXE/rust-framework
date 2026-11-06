# Database: migrations

- [Introduction](#introduction)
- [Generating migrations](#creating-a-migration)
- [Migration structure](#writing-migrations)
    - [Changing a migration that has run](#changing-a-migration-that-has-run)
    - [Running a migration without a transaction](#running-a-migration-without-a-transaction)
    - [Supporting several databases](#supporting-several-databases)
- [Running migrations](#running-migrations)
    - [Running migrations in production](#running-migrations-in-production)
    - [Dropping all tables](#dropping-all-tables)
    - [Checking which migrations have run](#checking-which-migrations-have-run)
    - [Choosing a connection](#choosing-a-connection)
    - [Creating a missing database](#creating-a-missing-database)
- [Registering migrations](#registering-migrations)
    - [Rebuilding after adding a migration](#rebuilding-after-adding-a-migration)
    - [Package migrations](#package-migrations)

<a name="introduction"></a>
## Introduction

Migrations are like version control for your database. They let your team define the schema in code, so every copy of your application, from a teammate's laptop to production, ends up with the same tables. Each migration is a Rust file that changes your schema with the [schema builder](schema.md) or with SQL.

Laravel Rust records each migration it runs in a `migrations` table, so `migrate` runs only the ones a database hasn't seen. Migrations compile into your application's binary, so a deployed server runs them without your source files.

<a name="creating-a-migration"></a>
## Generating migrations

Use the `make:migration` command to generate a migration. It creates a file in `database/migrations` whose name starts with the current UTC time, so migrations run in the order you create them:

```shell
cargo run -- make:migration create_posts_table
```

`make:migration` uses the migration's name to guess the table and whether the migration creates it. A name such as `create_posts_table` or `create_posts` starts the migration with a new `posts` table:

```rust
// database/migrations/2026_10_27_143000_create_posts_table.rs
use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("posts", |table| {
            table.id();
            table.timestamps();
        })
        .await
}
```

A name that ends in `_to_<table>`, `_from_<table>`, or `_in_<table>`, with or without `_table` after it, such as `add_slug_to_posts_table`, starts the migration with an empty `alter("posts", ..)` for you to fill in. When the name doesn't say which table, the migration starts empty. You may name the table yourself with `--create=posts` for a new table or `--table=posts` for an existing one.

`make:migration` converts the name to snake case, and never replaces an existing file. Laravel Rust records the migration by its file name without `.rs`.

<a name="writing-migrations"></a>
## Migration structure

A migration has one public `migrate` function. This one creates a `posts` table with the [schema builder](schema.md), which writes the SQL for your connection's database, so the same migration runs on PostgreSQL, MySQL, MariaDB, and SQLite:

```rust
// database/migrations/2026_10_27_143000_create_posts_table.rs
use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("posts", |table| {
            table.id();
            table.foreign_id("user_id").constrained().cascade_on_delete();
            table.string("title");
            table.timestamp("published_at").nullable();
            table.timestamps();

            table.index(["user_id", "published_at"]);
        })
        .await
}
```

A migration may also run SQL with the same [query API](database.md#raw-queries) as the rest of your application, such as `db::query!` to fill in data for a new column. `migrate` runs inside your application, so `config()` and the container work too.

A migration that takes `&mut AnyTransaction<'_>` runs in a transaction, and Laravel Rust records the migration in the same transaction. On PostgreSQL and SQLite, a failed migration leaves neither its changes nor its record behind, so you can fix it and run it again. Every query on the migration's connection joins the transaction, as in any [transaction](database.md#transactions).

> [!WARNING]
> MySQL and MariaDB commit the transaction when they run a statement that changes a table, such as `CREATE TABLE`, and every statement after it commits as it runs. A failed migration can leave those changes behind.

<a name="changing-a-migration-that-has-run"></a>
### Changing a migration that has run

Migrations only run forward. There's no `down` function and no command that rolls a migration back. To change or undo what a migration did, add a new migration, such as one that drops a column an earlier migration added:

```rust
// database/migrations/2026_11_02_090000_drop_posts_published_at.rs
use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("posts", |table| {
            table.drop_column("published_at");
        })
        .await
}
```

Don't edit a migration after another database, such as production, has run it. Laravel Rust records migrations by name, so that database never runs the edited version. When only your development database has run it, you may edit the migration, then rebuild the database with [`migrate:fresh`](#dropping-all-tables).

<a name="running-a-migration-without-a-transaction"></a>
### Running a migration without a transaction

Some statements can't run in a transaction, such as an [`online`](schema.md#indexes) index build on PostgreSQL, and a large backfill may need to commit in chunks. To run a migration without a transaction, take `&AnyConnection` instead:

```rust
// database/migrations/2026_10_27_160000_index_posts_slug.rs
use laravel::db::AnyConnection;

pub async fn migrate(db: &AnyConnection) -> laravel::Result<()> {
    // A failed concurrent build leaves an invalid index behind, so drop it before trying again.
    db.query("DROP INDEX CONCURRENTLY IF EXISTS posts_slug_index").statement().await?;

    db.schema()
        .alter("posts", |table| {
            table.index("slug").online();
        })
        .await?;

    Ok(())
}
```

Each statement commits on its own, and Laravel Rust records the migration once `migrate` returns `Ok`. When a migration fails partway, the statements that already ran stay, and the next `migrate` runs the whole migration again. Write these migrations so they're safe to run twice, as the `IF EXISTS` above does.

<a name="supporting-several-databases"></a>
### Supporting several databases

The schema builder writes each database's SQL for you, but Laravel Rust doesn't translate raw SQL. When a migration needs SQL the schema builder doesn't write, match on the connection's driver:

```rust
// database/migrations/2026_10_28_090000_index_published_posts.rs
use laravel::db::{AnyTransaction, Driver};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // MySQL and MariaDB have no partial indexes, so they index every row...
    let sql = match tx.driver() {
        Driver::Postgres | Driver::Sqlite => {
            "CREATE INDEX posts_published_at_index ON posts (published_at) WHERE published_at IS NOT NULL"
        }
        Driver::MySql | Driver::MariaDb => "CREATE INDEX posts_published_at_index ON posts (published_at)",
    };

    tx.query(sql).statement().await?;

    Ok(())
}
```

<a name="running-migrations"></a>
## Running migrations

To run every migration that hasn't run yet, use the `migrate` command:

```shell
cargo run -- migrate
```

`migrate` creates the `migrations` table the first time, then runs pending migrations in name order. If a migration fails, `migrate` stops and prints the database's error and the SQL that caused it. The migrations before it stay applied.

<a name="running-migrations-in-production"></a>
### Running migrations in production

In production, `migrate` and `migrate:fresh` ask for confirmation. To run without the prompt, such as in a deploy script, pass `--force` to your application's binary:

```shell
./app migrate --force
```

`migrate` doesn't lock the database, so run it from one server per deploy.

<a name="dropping-all-tables"></a>
### Dropping all tables

`migrate:fresh` drops every table and view in the database, then runs every migration. Use it to rebuild a development database:

```shell
cargo run -- migrate:fresh
```

> [!WARNING]
> `migrate:fresh` drops every table and view, including those no migration created, and deletes all of their data.

<a name="checking-which-migrations-have-run"></a>
### Checking which migrations have run

`migrate:status` lists every migration, with the batch of `migrate` runs it ran in and its status:

```text
Migration                                  Batch  Status
2026_09_01_120000_create_audits_table      1      Ran, not registered
2026_10_20_090000_create_teams_table       1      Ran
2026_10_21_110000_add_team_to_users               Pending, out of order
2026_10_27_143000_create_posts_table       2      Ran
2026_10_28_101500_create_comments_table           Pending
```

`Pending, out of order` marks a pending migration that's older than one that has already run, such as one merged from another branch. `migrate` still runs it. `not registered` marks a recorded migration that your application no longer includes.

<a name="choosing-a-connection"></a>
### Choosing a connection

Migrations run on the default connection. To run them on another, pass `--database` to any migration command. While the command runs, that connection is also the default, so a migration's connection-free `db::query!` calls use it too:

```shell
cargo run -- migrate --database reporting
```

<a name="creating-a-missing-database"></a>
### Creating a missing database

When your PostgreSQL or MySQL connection names a database that doesn't exist yet, `migrate` and `migrate:fresh` offer to create it, and `--force` creates it without asking. Laravel Rust creates the database with the connection's credentials, so its user needs permission to create databases.

For SQLite, add `?mode=rwc` to the connection URL, and the database file is created on first use.

<a name="registering-migrations"></a>
## Registering migrations

The skeleton registers its `database/migrations` directory in `src/app.rs`:

```rust
Application::configure()
    .with_migrations(laravel::db::migrations!("database/migrations"))
```

`migrations!` reads the directory when your application compiles, and includes each `.rs` file in it, but not its subdirectories. A migration without a `migrate` function, or with a parameter of the wrong type, doesn't compile.

<a name="rebuilding-after-adding-a-migration"></a>
### Rebuilding after adding a migration

Editing a migration rebuilds your application, but Cargo doesn't notice an added or deleted one on its own. The skeleton's `build.rs` tells Cargo to watch the migrations directory:

```rust
// build.rs
fn main() {
    println!("cargo::rerun-if-changed=database/migrations");
}
```

If you move your migrations, change the path in both places.

<a name="package-migrations"></a>
### Package migrations

A package registers its migrations in its service provider's `register` method. Applications run them along with their own, in name order:

```rust
use laravel::container::Registrar;

fn register(&self, app: &mut Registrar) {
    app.migrations().add(laravel::db::migrations!("database/migrations"));
}
```

The package needs the same `build.rs` as the skeleton.
