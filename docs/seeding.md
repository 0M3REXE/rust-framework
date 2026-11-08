# Database: seeding

- [Introduction](#introduction)
- [Writing seeders](#writing-seeders)
    - [Where seeders live](#where-seeders-live)
    - [Using model factories](#using-model-factories)
    - [Calling additional seeders](#calling-additional-seeders)
    - [Muting model events](#muting-model-events)
    - [Seeders you can run again](#seeders-you-can-run-again)
- [Running seeders](#running-seeders)
    - [Seeding after migrating](#seeding-after-migrating)
    - [Choosing a connection](#choosing-a-connection)
    - [Forcing seeders to run in production](#forcing-seeding-production)
- [Seeding in tests](#seeding-in-tests)

<a name="introduction"></a>
## Introduction

A fresh database is empty, so a new teammate who clones your application has nothing to log in with, and every page that lists posts shows an empty state. A seeder fills the database with the rows you need to work: a user to log in as, a few dozen posts, the roles your application expects.

A seeder is an async function marked `#[seeder]`. The skeleton's seeders live in `database/seeders`, and its `database` seeder runs when you seed without naming one:

```rust
// database/seeders/mod.rs
use laravel::db::seeder;
use laravel::model::create;

use crate::models::User;

/// Seed the application's database.
#[seeder(default, without_events)]
pub async fn database() -> laravel::Result<()> {
    // User::factory().count(10).create().await?;

    User::first_or_create(
        User::email.eq("test@example.com"),
        create!(User::factory() {
            name: "Test User",
            email: "test@example.com",
        }),
    )
    .await?;

    Ok(())
}
```

Run it with the `db:seed` command:

```shell
cargo run -- db:seed
```

<a name="writing-seeders"></a>
## Writing seeders

A seeder takes no parameters and returns `laravel::Result<()>`. Inside it, write rows however you like: with [`create!`](models.md#creating-models), the [query builder](queries.md), raw SQL, or [model factories](factories.md). The function's name is the seeder's name. This seeder creates the roles an application expects:

```rust
// database/seeders/roles.rs
use laravel::db::seeder;
use laravel::model::create;

use crate::models::Role;

/// The roles every user is given one of.
#[seeder]
pub async fn roles() -> laravel::Result<()> {
    let roles = ["admin", "editor", "viewer"].map(|name| create!(Role { name }));
    Role::upsert(roles, [Role::name], [Role::name]).await?;

    Ok(())
}
```

`upsert` matches roles by `name`, which needs a unique index, so running the seeder again adds no duplicates.

A seeder runs inside your application, like a [console command](console.md), so `config()`, `laravel::resolve`, and your models all work. To use a service, resolve it in the body:

```rust
let importer = laravel::resolve::<CatalogImporter>().await?;
```

<a name="where-seeders-live"></a>
### Where seeders live

The skeleton mounts `database/seeders` as the `seeders` module in `src/lib.rs`:

```rust
// src/lib.rs
#[path = "../database/seeders/mod.rs"]
pub mod seeders;
```

Your application finds every `#[seeder]` function in its crate on its own, so a new seeder needs only a file and a `mod` line. Declare each file in `database/seeders/mod.rs`, and export the seeder so other seeders and your tests can call it:

```rust
// database/seeders/mod.rs
mod posts;
mod roles;

pub use posts::posts;
pub use roles::roles;
```

Two seeders with the same name, or two marked `default`, stop your application from starting.

<a name="using-model-factories"></a>
### Using model factories

Writing out every column of fifty users is tedious. [Model factories](factories.md) make the rows for you, with fake data that's different on every run. This seeder creates ten users, each with five published posts:

```rust
// database/seeders/posts.rs
use laravel::db::seeder;

use crate::models::{Post, User};

/// Ten users, each with five published posts.
#[seeder]
pub async fn posts() -> laravel::Result<()> {
    User::factory()
        .count(10)
        .has(User::posts, Post::factory().published().count(5))
        .create()
        .await?;

    Ok(())
}
```

A factory hashes each password once, so seeding a thousand users costs one bcrypt hash. For thousands of rows that you don't need back as models, use the factory's [`insert`](factories.md#inserting-many-rows), which writes them in a few statements.

<a name="calling-additional-seeders"></a>
### Calling additional seeders

To run one seeder from another, call it. Your `database` seeder can then run every other seeder in the order you choose:

```rust
/// Seed the application's database.
#[seeder(default, without_events)]
pub async fn database() -> laravel::Result<()> {
    roles().await?;
    posts().await?;
    comments().await?;

    Ok(())
}
```

Each seeder runs at most once each time you seed. When it's called again, it returns without running. So a seeder may call the seeders it depends on, and the rows they write still appear once. Here, `comments` needs posts, and runs `posts` itself when you seed only the comments:

```rust
// database/seeders/comments.rs
use laravel::db::seeder;

use crate::models::{Comment, Post, User};

/// Three hundred comments on the existing posts.
#[seeder]
pub async fn comments() -> laravel::Result<()> {
    super::posts().await?;

    let users = User::all().await?;
    let posts = Post::all().await?;

    Comment::factory().count(300).recycle(&users).recycle(&posts).insert().await?;

    Ok(())
}
```

When you need the same rows several times with different values, such as two teams of different sizes, write a plain `async fn` that takes them, and call it from your seeders.

<a name="muting-model-events"></a>
### Muting model events

Seeding fifty users shouldn't send fifty welcome emails. `#[seeder(without_events)]` mutes [model events](models.md#muting-events) while the seeder runs, including in every seeder it calls, so listeners for `Created<User>` don't run. Hooks still run, so a slug that `creating` sets is still written. The skeleton's `database` seeder mutes events this way.

<a name="seeders-you-can-run-again"></a>
### Seeders you can run again

A seeder that inserts the same user twice fails on the `email` column's unique index. To make a seeder safe to run again, find or create its rows with [`first_or_create`](models.md#finding-or-creating-models), `update_or_create`, or `upsert`, as the skeleton's `database` seeder does. Do this for any seeder you run in production, such as one that adds new roles.

When the create comes from a factory, as the skeleton's does, set the condition's columns in it too. The factory's values replace the condition's, so without `email: "test@example.com"`, each run would create a user with a new random email.

Data that your code needs before it can run, such as a row it reads on every request, belongs in a [migration](migrations.md), which runs once per database and runs in every deploy.

<a name="running-seeders"></a>
## Running seeders

`db:seed` runs your default seeder. To run one seeder instead, name it:

```shell
cargo run -- db:seed
cargo run -- db:seed posts
```

Each run is one transaction, so if a seeder fails, nothing it or any other seeder wrote is kept. Fix the seeder, and run it again. `db:seed` prints a line for each seeder as it finishes, with how long it took. The seeder you ran finishes last, after the seeders it calls:

```text
◆ roles  2.1ms
◆ posts  118.0ms
◆ comments  41.6ms
◆ database  163.2ms
◆ Database seeded.
```

A misspelled name fails before anything is written, and the error lists your seeders.

Every query on the seeded connection joins the transaction. A few things behave differently inside one:

- On MySQL, a statement that changes a table, such as `CREATE TABLE` or `TRUNCATE`, commits the transaction, so a failure after it keeps the rows before it.
- To insert rows before the rows they reference, wrap the work in [`without_foreign_key_constraints`](schema.md#turning-foreign-key-checks-off). On PostgreSQL, this works only for foreign keys created with `.deferrable()`.
- Jobs dispatched [after commit](database.md#transactions) are dispatched once every seeder finishes.

<a name="seeding-after-migrating"></a>
### Seeding after migrating

To rebuild your development database and seed it in one step, pass `--seed` to `migrate:fresh`. `--seeder` runs another seeder instead of the default. `migrate` takes the same options:

```shell
cargo run -- migrate:fresh --seed
cargo run -- migrate:fresh --seeder=posts
```

<a name="choosing-a-connection"></a>
### Choosing a connection

Seeders write to your default connection. To seed another, pass `--database`. While the seeders run, that connection is the default, so your models and queries use it without naming it:

```shell
cargo run -- db:seed --database=reporting
```

<a name="forcing-seeding-production"></a>
### Forcing seeders to run in production

Seeding can change or replace data, so in production `db:seed` asks before it runs. To seed without the prompt, such as in a deploy script, pass `--force`:

```shell
./app db:seed roles --force
```

<a name="seeding-in-tests"></a>
## Seeding in tests

Your tests can run seeders too: one seeder in one test, before every test, or once into each test database. The [testing guide](testing.md#seeding-the-database) shows how.
