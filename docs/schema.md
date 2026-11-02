# Database: schema builder

- [Introduction](#introduction)
- [Tables](#tables)
    - [Creating tables](#creating-tables)
    - [Changing tables](#changing-tables)
    - [Renaming and dropping tables](#renaming-and-dropping-tables)
    - [Table options](#table-options)
- [Columns](#columns)
    - [Column types](#column-types)
    - [Column modifiers](#column-modifiers)
    - [Defaults](#defaults)
    - [Generated columns](#generated-columns)
    - [Changing columns](#changing-columns)
    - [Renaming and dropping columns](#renaming-and-dropping-columns)
- [Indexes](#indexes)
    - [Creating indexes](#creating-indexes)
    - [Renaming and dropping indexes](#renaming-and-dropping-indexes)
- [Foreign keys](#foreign-keys)
    - [Turning foreign key checks off](#turning-foreign-key-checks-off)
- [Check constraints](#check-constraints)
- [Vector columns](#vector-columns)
- [Inspecting the schema](#inspecting-the-schema)
- [How SQLite changes tables](#how-sqlite-changes-tables)
- [Seeing the SQL](#seeing-the-sql)

<a name="introduction"></a>
## Introduction

The schema builder creates and changes tables from Rust. You describe a table once, and Laravel Omega writes the DDL for the connection's database. A migration that uses it runs unchanged on PostgreSQL, MySQL, MariaDB, and SQLite.

Call `schema()` on a migration's transaction or on a connection, then `.await` the change:

```rust
// database/migrations/2026_10_27_143000_create_posts_table.rs
use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("posts", |table| {
            table.id();
            table.foreign_id("user_id").constrained().cascade_on_delete();
            table.string("title");
            table.string("slug").unique();
            table.text("body").nullable();
            table.timestamp("published_at").nullable();
            table.timestamps();

            table.index(["user_id", "published_at"]);
        })
        .await
}
```

The closure receives a `Blueprint`. Each column method returns the new column, so modifiers such as `nullable` chain onto it. Nothing runs until you `.await` the change.

Each method on `schema()` takes the schema, so call `schema()` again for the next change:

```rust
tx.schema().drop_if_exists("drafts").await?;
tx.schema().rename("articles", "posts").await?;
```

On a connection, each change commits as it runs. On SQLite, a change runs in one transaction, so a change that fails leaves the tables as they were. In a transaction, the changes commit or roll back with it on PostgreSQL and SQLite. MySQL and MariaDB commit every DDL statement as it runs, as the [migrations guide](migrations.md#writing-migrations) explains.

<a name="tables"></a>
## Tables

<a name="creating-tables"></a>
### Creating tables

`create` takes the table's name and a closure that adds its columns, indexes, and constraints:

```rust
tx.schema()
    .create("flights", |table| {
        table.id();
        table.string("name");
        table.string("airline");
        table.timestamps();
    })
    .await?;
```

A name such as `"analytics.events"` creates the table in another PostgreSQL schema, MySQL or MariaDB database, or attached SQLite database.

<a name="changing-tables"></a>
### Changing tables

`alter` takes the same closure. New columns are added, and the closure's other methods change or drop what the table already has:

```rust
tx.schema()
    .alter("users", |table| {
        table.integer("votes").default(0);
        table.rename_column("bio", "about");
        table.drop_column("legacy_flags");
    })
    .await?;
```

SQLite can't change some things in place. For those, Laravel Omega rebuilds the table, as [How SQLite changes tables](#how-sqlite-changes-tables) explains.

<a name="renaming-and-dropping-tables"></a>
### Renaming and dropping tables

```rust
tx.schema().rename("posts", "articles").await?;
tx.schema().drop("articles").await?;
tx.schema().drop_if_exists("drafts").await?;
```

`drop` fails when the table doesn't exist. `drop_if_exists` doesn't. A renamed table keeps the names of its indexes and foreign keys. On PostgreSQL, its primary key takes the new table's name, `{table}_pkey`, so `drop_primary` still finds it.

<a name="table-options"></a>
### Table options

These blueprint methods apply to `create`:

| Method | Effect |
| --- | --- |
| `table.temporary()` | Creates a temporary table, which only this database session sees |
| `table.engine("InnoDB")` | Sets the MySQL and MariaDB storage engine |
| `table.charset("utf8mb4")` | Sets the MySQL and MariaDB default character set |
| `table.collation("utf8mb4_unicode_ci")` | Sets the MySQL and MariaDB default collation |
| `table.comment("Blog posts")` | Adds a comment on PostgreSQL, MySQL, and MariaDB. It works in `alter` too |

The other databases ignore the options that are only for MySQL and MariaDB. `alter` fails if you set `temporary`, `engine`, `charset`, or `collation`.

<a name="columns"></a>
## Columns

<a name="column-types"></a>
### Column types

Each column type is a blueprint method that takes the column's name:

| Method | Column |
| --- | --- |
| `id()` | An auto-incrementing unsigned big integer primary key named `id` |
| `increments`, `big_increments`, `medium_increments`, `small_increments`, `tiny_increments` | An auto-incrementing unsigned integer primary key of that size |
| `integer`, `big_integer`, `medium_integer`, `small_integer`, `tiny_integer` | An integer of that size |
| `float`, `double` | A floating-point number |
| `decimal(name, total, places)` | An exact decimal with `total` digits, `places` of them after the decimal point |
| `boolean` | A boolean. MySQL, MariaDB, and SQLite store it as `tinyint(1)` |
| `char`, `string` | Text of up to 255 characters. Set another length with `.length(n)` |
| `tiny_text`, `text`, `medium_text`, `long_text` | Longer text. Only MySQL and MariaDB distinguish the sizes |
| `enumeration(name, ["draft", "published"])` | Text that must be one of the values. PostgreSQL and SQLite add a check constraint |
| `set(name, values)` | A MySQL and MariaDB `set` |
| `json`, `jsonb` | A JSON document. Only PostgreSQL distinguishes `jsonb`, and SQLite stores text |
| `date`, `time`, `time_tz`, `date_time`, `date_time_tz`, `timestamp`, `timestamp_tz` | Dates and times. Only PostgreSQL stores the time zone of the `_tz` types |
| `timestamps()`, `timestamps_tz()` | Nullable `created_at` and `updated_at` columns. `.precision(6)` sets both |
| `soft_deletes()`, `soft_deletes_tz()` | A nullable `deleted_at` column |
| `year` | A year |
| `binary` | Binary data. With `.length(n)`, MySQL and MariaDB store `varbinary(n)`. Add `.fixed()` for `binary(n)` |
| `uuid`, `ulid` | A UUID or ULID |
| `foreign_id`, `foreign_uuid`, `foreign_ulid` | A key of another table, ready for [a foreign key](#foreign-keys) |
| `ip_address`, `mac_address` | A network address. PostgreSQL uses `inet` and `macaddr` |
| `geometry`, `geography` | A spatial value. PostgreSQL needs the PostGIS extension |
| `vector(name, dimensions)` | An embedding. See [Vector columns](#vector-columns) |
| `morphs`, `uuid_morphs`, `ulid_morphs`, and their `nullable_` forms | `{name}_type` and `{name}_id` columns with an index on both |
| `remember_token()` | A nullable `remember_token` of 100 characters |

PostgreSQL and SQLite have no unsigned integers, so `id()` and `foreign_id` are signed there.

<a name="column-modifiers"></a>
### Column modifiers

Modifiers chain onto a column:

```rust
table.string("nickname").length(50).nullable().comment("Shown next to posts");
```

| Modifier | Effect |
| --- | --- |
| `.nullable()` | Allows NULL. Columns are `not null` otherwise |
| `.default(value)` | Sets the value an insert gets when it doesn't set the column. See [Defaults](#defaults) |
| `.use_current()` | Defaults a date or time column to the current time |
| `.use_current_on_update()` | On MySQL and MariaDB, sets a timestamp to the current time whenever its row changes |
| `.stored_as(expr)`, `.virtual_as(expr)` | Generates the column. See [Generated columns](#generated-columns) |
| `.unsigned()` | Makes an integer unsigned on MySQL and MariaDB |
| `.auto_increment()` | Makes an integer auto-incrementing, which also makes it the primary key |
| `.starting_value(1000)` | Sets the first value of an auto-incrementing column on PostgreSQL, MySQL, and MariaDB |
| `.length(n)` | Sets the length of a `string`, `char`, or `binary` column |
| `.precision(n)` | Sets the fractional digits of seconds a time column keeps, or the bits of a float |
| `.comment(text)` | Adds a comment on PostgreSQL, MySQL, and MariaDB |
| `.charset(name)`, `.collation(name)` | Sets a text column's character set on MySQL and MariaDB, or its collation |
| `.after(column)`, `.first()` | Places a new column on MySQL and MariaDB |
| `.invisible()` | Leaves the column out of `select *` on MySQL and MariaDB |
| `.instant()`, `.lock(Lock::None)` | On MySQL and MariaDB, adds or changes the column without copying the table, or without blocking writes. See [Changing large tables](#changing-large-tables) |
| `.primary()`, `.unique()`, `.index()`, `.full_text()`, `.spatial_index()` | Adds an index on the column. See [Indexes](#indexes) |

To place several new columns, add them in `table.after(column, |table| { .. })`. Each one follows the one before it:

```rust
table.after("password", |table| {
    table.string("address_line1");
    table.string("address_line2").nullable();
    table.string("city");
});
```

A modifier that doesn't apply to the column's type, such as `.unsigned()` on a string, fails when the change runs. The error names the modifier and the column.

<a name="defaults"></a>
### Defaults

`.default` takes a value or an expression. A value, such as `0`, `false`, or `"draft"`, becomes an SQL literal. An expression, such as `db::raw!(..)`, becomes an expression default:

```rust
use laravel::db;

tx.schema()
    .create("flights", |table| {
        table.id();
        table.string("status").default("scheduled");
        table.integer("seats").default(180);
        table.boolean("international").default(false);
        table.json("movies").default("[]");
        table.string("code").default(db::raw!("lower('ABC')"));
    })
    .await?;
```

An expression is SQL that Laravel Omega doesn't translate, so write one that each of your databases runs. For example, PostgreSQL has `json_array()` only from version 16.

DDL can't take parameters, so Laravel Omega escapes each value for the database it writes for. Text that contains NUL fails. On MariaDB, text with a backslash also fails in checks, generated columns, and the defaults of text and JSON columns. MariaDB stores these as expressions, and it reads a backslash in an expression by the session's SQL mode. MySQL accepts only expression defaults on text, binary, and JSON columns, so Laravel Omega wraps those literals in parentheses there.

<a name="generated-columns"></a>
### Generated columns

A generated column computes its value from other columns. Pass an expression built with `col`:

```rust
use laravel::db::col;

tx.schema()
    .create("line_items", |table| {
        table.id();
        table.integer("price");
        table.integer("quantity");
        table.integer("total").stored_as(col("price") * col("quantity"));
    })
    .await?;
```

`stored_as` computes the value when a row is written and stores it. `virtual_as` computes it when the column is read. PostgreSQL added virtual generated columns in version 18, and earlier versions reject them.

<a name="changing-columns"></a>
### Changing columns

To change an existing column, define it again in `alter` and end with `.change()`:

```rust
tx.schema()
    .alter("users", |table| {
        table.string("name").length(100).nullable().change();
    })
    .await?;
```

The new definition replaces the old one whole, so list every modifier the column keeps. A column that was `nullable` and isn't marked `nullable` again becomes `not null`, and a default or comment that the new definition doesn't repeat is dropped. Its indexes and its primary key stay.

When the type changes on PostgreSQL, `.using` converts the existing values:

```rust
table.date("birthday").change().using(db::raw!("birthday::date"));
```

<a name="renaming-and-dropping-columns"></a>
### Renaming and dropping columns

```rust
tx.schema()
    .alter("users", |table| {
        table.rename_column("bio", "about");
        table.drop_column(["legacy_flags", "legacy_notes"]);
    })
    .await?;
```

`drop_column` takes one name or a list. Dropping a column drops the indexes on it too, except that MySQL and MariaDB take the column out of an index on several columns and keep the index. `drop_timestamps`, `drop_soft_deletes`, `drop_remember_token`, and `drop_morphs` drop the columns their counterparts add.

<a name="indexes"></a>
## Indexes

<a name="creating-indexes"></a>
### Creating indexes

Add an index on one column with a modifier, or on several with a blueprint method:

```rust
tx.schema()
    .create("users", |table| {
        table.id();
        table.string("email").unique();
        table.foreign_id("team_id");
        table.timestamps();

        table.index(["team_id", "created_at"]);
    })
    .await?;
```

| Method | Index |
| --- | --- |
| `primary(columns)` | The primary key |
| `unique(columns)` | A unique index |
| `index(columns)` | An index |
| `full_text(columns)` | A full-text index for [`db::search`](queries.md#full-text-search), on PostgreSQL, MySQL, and MariaDB |
| `spatial_index(columns)` | A spatial index, except on SQLite |
| `vector_index(column)` | A cosine-distance index. See [Vector columns](#vector-columns) |

Laravel Omega names an index `{table}_{columns}_{kind}`, such as `users_email_unique` or `users_team_id_created_at_index`. Give it another name with `.name(..)`:

```rust
table.unique(["team_id", "email"]).name("users_team_email_unique");
```

`.algorithm(..)` sets an index's method, such as `gin` for a PostgreSQL `jsonb` or array column, or `hash` on MySQL and MariaDB. It applies to `index`, and SQLite ignores it:

```rust
table.index("attributes").algorithm("gin");
```

On PostgreSQL, a full-text index indexes the same expression that `db::search` compiles to, with the `english` configuration. Set another with `.language("simple")`, and pass the same one to the search's `language`, so searches use the index.

Building an index locks the table against writes until it finishes. On PostgreSQL, `.online()` builds it `concurrently`, so writes continue. PostgreSQL can't do this in a transaction, so run the change in a [migration without one](migrations.md#running-a-migration-without-a-transaction). Other databases ignore `.online()`:

```rust
db.schema()
    .alter("users", |table| {
        table.index("last_seen_at").online();
    })
    .await?;
```

<a name="changing-large-tables"></a>
### Changing large tables

On MySQL and MariaDB, `.instant()` adds or changes a column by changing only the table's metadata, without copying its rows. `drop_column(..)` takes both too. `.lock(..)` sets how much a column, index, or foreign key change may lock: `Lock::None` lets reads and writes continue, `Lock::Shared` lets reads continue, and `Lock::Exclusive` blocks both. When the database can't make the change that way, the statement fails instead of copying or locking the table. Other databases ignore both:

```rust
use laravel::db::schema::Lock;

db.schema()
    .alter("orders", |table| {
        table.string("coupon").nullable().instant();
        table.index("coupon").lock(Lock::None);
    })
    .await?;
```

<a name="renaming-and-dropping-indexes"></a>
### Renaming and dropping indexes

Each drop method takes the index's name, or its columns as a list, which name it by convention:

```rust
tx.schema()
    .alter("users", |table| {
        table.drop_unique(["email"]);
        table.drop_index("users_team_id_created_at_index");
        table.rename_index("users_name_index", "users_display_name_index");
    })
    .await?;
```

The drop methods are `drop_primary`, `drop_unique`, `drop_index`, `drop_full_text`, `drop_spatial_index`, and `drop_vector_index`.

<a name="foreign-keys"></a>
## Foreign keys

`constrained` adds a foreign key to a key column. It finds the table from the column's name, so `user_id` references `id` on `users`:

```rust
table.foreign_id("user_id").constrained().cascade_on_delete();
```

`references` names the table instead, and `.column(..)` references a column other than `id`. `foreign` takes several columns and names the columns they reference:

```rust
table.foreign_id("author_id").references("users").null_on_delete();
table.foreign_uuid("team_uuid").references("teams").column("uuid");
table.foreign(["order_number"]).references("orders", ["number"]).cascade_on_update();
```

These methods choose what happens when the referenced row is deleted or its key changes:

| Method | Effect |
| --- | --- |
| `cascade_on_delete()`, `cascade_on_update()` | Deletes the row, or changes its key |
| `restrict_on_delete()`, `restrict_on_update()` | Refuses the change |
| `null_on_delete()`, `null_on_update()` | Sets the key to NULL |
| `no_action_on_delete()`, `no_action_on_update()` | Refuses the change, checked at the end of the statement |
| `on_delete(action)`, `on_update(action)` | Takes a `ReferentialAction`, including `SetDefault`, which sets the key to its default. MySQL's InnoDB rejects `SetDefault` |

On PostgreSQL and SQLite, a foreign key can check its references when the transaction commits instead, so the transaction can insert rows in any order. `.initially_deferred()` always waits for the commit. `.deferrable()` checks each statement unless the transaction defers it, as [`without_foreign_key_constraints`](#turning-foreign-key-checks-off) does on PostgreSQL. MySQL and MariaDB ignore both:

```rust
table.foreign_id("manager_id").references("employees").initially_deferred();
```

A foreign key is named `{table}_{columns}_foreign` unless you give it a `.name(..)`. Drop it by its name or by its columns:

```rust
table.drop_foreign("posts_user_id_foreign");
table.drop_foreign(["user_id"]);
```

`drop_constrained_foreign_id("user_id")` drops the foreign key by its conventional name, then the column.

<a name="turning-foreign-key-checks-off"></a>
### Turning foreign key checks off

To truncate or seed tables in any order, run the work in `without_foreign_key_constraints` on a connection's schema. The work runs in a transaction on one connection with foreign key checks off, and queries on that connection join the transaction. The checks come back on when the transaction ends, even when the work fails:

```rust
db.schema()
    .without_foreign_key_constraints(async |_| {
        db::table("users").truncate().await?;
        db::table("posts").truncate().await
    })
    .await?;
```

The databases differ in what they allow:

- SQLite checks every reference before the transaction commits, so the work must leave no row that references a missing row.
- MySQL and MariaDB check nothing until the checks come back on, and they don't check the rows the work changed.
- PostgreSQL can't turn checks off. It defers foreign keys created `deferrable` to the commit, and checks others on each statement. `truncate` on PostgreSQL removes the rows that reference the table itself.

Inside a transaction, the checks can't change, so `without_foreign_key_constraints` fails there.

<a name="check-constraints"></a>
## Check constraints

A check constraint is a condition every row must meet. Write it as a [query builder condition](queries.md#conditions):

```rust
use laravel::db::col;

tx.schema()
    .create("products", |table| {
        table.id();
        table.decimal("price", 8, 2);
        table.check("products_price_check", col("price").ge(0));
    })
    .await?;
```

Values in the condition become literals, as in [defaults](#defaults). Drop a check with `table.drop_check("products_price_check")`.

<a name="vector-columns"></a>
## Vector columns

A vector column stores an embedding for [vector similarity](queries.md#vector-similarity) queries. It runs on PostgreSQL with the pgvector extension, and on MariaDB 11.7 or later. MySQL and SQLite fail.

```rust
tx.schema().ensure_vector_extension().await?;
tx.schema()
    .create("documents", |table| {
        table.id();
        table.text("body");
        table.vector("embedding", 1536).index();
    })
    .await?;
```

`ensure_vector_extension` creates pgvector on PostgreSQL if it's missing, and fails on other databases. `.index()` on a vector column adds a cosine-distance index, which `vector_index` adds too. PostgreSQL builds an HNSW index. MariaDB indexes only a `not null` vector column, and only one vector column per table.

<a name="inspecting-the-schema"></a>
## Inspecting the schema

These methods read what a database has:

```rust
let db = laravel::db::default_connection()?;

if !db.schema().has_table("flights").await? {
    // ..
}
let has_email = db.schema().has_column("users", "email").await?;
let has_names = db.schema().has_columns("users", ["first_name", "last_name"]).await?;
let has_index = db.schema().has_index("users", "users_email_unique").await?;
let has_unique_email = db.schema().has_unique("users", ["email"]).await?;

for column in db.schema().columns("users").await? {
    println!("{} {} nullable: {}", column.name, column.type_name, column.nullable);
}
```

| Method | Returns |
| --- | --- |
| `has_table(table)` | Whether the table exists |
| `has_column(table, column)` | Whether the table has the column, ignoring case |
| `has_columns(table, columns)` | Whether the table has every one of the columns, ignoring case |
| `has_index(table, index)` | Whether the table has an index or primary key with that name, ignoring case, or on exactly those columns, in order |
| `has_unique(table, index)` | The same, for unique indexes and the primary key |
| `has_view(view)` | Whether the view exists, ignoring case |
| `tables()` | The `Table`s of the PostgreSQL search path, the MySQL or MariaDB database, or the SQLite `main` database |
| `views()` | The `View`s of the same schemas, with each one's query |
| `columns(table)` | The table's `Column`s in order, with each one's type, nullability, default, auto-increment, and comment |
| `indexes(table)` | The table's `Index`es, with each one's columns and whether it's unique or the primary key |
| `foreign_keys(table)` | The table's `ForeignKey`s, with each one's columns, the table and columns they reference, and their `ReferentialAction`s. SQLite doesn't report their names |
| `types()` | The `UserType`s of the PostgreSQL search path, such as enums and domains. Other databases have none, so it fails there |

Types and defaults are SQL, as the database reports them, so they differ between databases.

<a name="how-sqlite-changes-tables"></a>
## How SQLite changes tables

SQLite can rename columns in place, and add columns whose default is a value. It drops a column in place after Laravel Omega drops the indexes on it. SQLite needs a new table for these changes:

- Changing a column.
- Adding a primary key, foreign key, or check, or dropping one.
- Adding a column with an expression default, `use_current`, or `stored_as`. SQLite adds these columns in place only to an empty table, so Laravel Omega always rebuilds the table, and the change works the same with or without rows.

Laravel Omega follows SQLite's procedure in the change's transaction:

1. It reads the table's definition from `sqlite_master` and applies the blueprint's changes to it.
2. It creates the new table under a temporary name and copies the rows into it. An `autoincrement` key keeps counting from the old table's last key, so the keys of deleted rows aren't used again.
3. It drops the old table, renames the new one, and recreates the indexes and triggers. Views that select from the table keep working.

SQLx turns on SQLite's foreign key enforcement by default. Dropping the old table deletes its rows, which would run the `on delete` actions of rows in other tables that reference it. SQLite ignores the enforcement setting inside a transaction, so Laravel Omega turns enforcement off before the change's transaction begins and back on after it ends. Before the transaction commits, it runs `pragma foreign_key_check`, so a change that leaves a row referencing a missing row fails and rolls back. Migrations that take a transaction work the same way.

A change inside a transaction you opened can't turn enforcement off. There, a rebuild fails while rows in other tables reference the table, and the error names the referencing table. Make such a change outside the transaction.

<a name="seeing-the-sql"></a>
## Seeing the SQL

`to_sql` returns the statements a change runs, without running them:

```rust
let statements = db.schema()
    .create("tags", |table| {
        table.id();
        table.string("name").unique();
    })
    .to_sql()?;
```

On SQLite, a change that rebuilds the table, renames an index, or drops a column has no SQL until it runs, because it reads the table's definition from the database. `to_sql` fails for those.
