# Database: query builder

- [Introduction](#introduction)
- [Running queries](#running-queries)
    - [Retrieving rows](#retrieving-rows)
    - [Aggregates](#aggregates)
    - [Chunking and streaming](#chunking-and-streaming)
- [Select statements](#select-statements)
- [Conditions](#conditions)
    - [Comparing columns and values](#comparing-columns-and-values)
    - [Combining conditions](#combining-conditions)
    - [Lists, nulls, and ranges](#lists-nulls-and-ranges)
    - [Subqueries and exists](#subqueries-and-exists)
    - [JSON columns](#json-columns)
    - [Dates](#dates)
    - [Full-text search](#full-text-search)
    - [Vector similarity](#vector-similarity)
- [Raw expressions](#raw-expressions)
- [Joins](#joins)
- [Unions](#unions)
- [Ordering, grouping, limit, and offset](#ordering-grouping-limit-and-offset)
- [Conditional clauses](#conditional-clauses)
- [Inserts](#inserts)
    - [Upserts](#upserts)
- [Updates](#updates)
- [Deletes](#deletes)
- [Pessimistic locking](#pessimistic-locking)
- [Connections and transactions](#connections-and-transactions)
- [Debugging](#debugging)

<a name="introduction"></a>
## Introduction

The query builder lets you write database queries in Rust and get typed rows back. You describe what you want, and Laravel Omega writes the SQL for your connection's database, binds every value as a parameter, and runs it. The same query works on PostgreSQL, MySQL, MariaDB, and SQLite, and it uses the same connections, read and write routing, and transactions as [raw queries](database.md#raw-queries).

Start a query with `db::table`, add clauses, and finish with a method that runs it:

```rust
use laravel::db::{self, col};

#[derive(db::FromRow)]
struct User {
    id: i64,
    name: String,
}

let users: Vec<User> = db::table("users")
    .filter(col("active").eq(true) & col("votes").gt(100))
    .order_by(col("created_at").desc())
    .limit(10)
    .get()
    .await?;
```

A query is an ordinary Rust value. You can store it, return it from a function, clone it, and send it to another task. Nothing reaches the database until you await a method such as `get`, `count`, or `update`. Running a query only borrows it, so one query can count rows and then fetch them:

```rust
let paid = db::table("orders").filter(col("status").eq("paid"));

let total = paid.count().await?;
let orders: Vec<Order> = paid.order_by("id").limit(20).get().await?;
```

<a name="running-queries"></a>
## Running queries

<a name="retrieving-rows"></a>
### Retrieving rows

`get` maps every row with [`db::FromRow`](database.md#mapping-rows-to-structs), so a query returns structs, or single values when it selects one column:

| Method | Returns |
| --- | --- |
| `get::<T>()` | Every row, as `Vec<T>` |
| `first::<T>()` | The first row, or `None` |
| `find::<T>(id)` | The row whose `id` column equals `id`, or `None` |
| `sole::<T>()` | The only matching row. Fails with a 404 error when no row matches, and a 500 error when several do |
| `value::<T>(column)` | One column of the first row, or `None` |
| `pluck::<T>(column)` | One column of every row, as `Vec<T>` |
| `get::<(A, B)>()` | Every row as a tuple, one column per element |
| `exists()` | Whether any row matches |

```rust
let user: Option<User> = db::table("users").find(42).await?;

let email: Option<String> = db::table("users")
    .filter(col("name").eq("Taylor"))
    .value("email")
    .await?;

let titles: Vec<String> = db::table("posts")
    .filter(col("featured").eq(true))
    .pluck("title")
    .await?;

let ids: Vec<i64> = db::table("users").select(["id"]).get().await?;
```

Give the row type with a type annotation, as above, or a turbofish, such as `first::<User>()`. On a model query, `pluck` and `value` take a [typed column](models.md#filtering-with-typed-columns) and return its type, so they need neither. To turn a missing row into a 404 response, use `or_abort` from the prelude:

```rust
let user: User = db::table("users").find(id).await?.or_abort(404)?;
```

A tuple maps a row by position, one column per element. Collect pairs into a map to key one column by another:

```rust
use std::collections::HashMap;

let titles: HashMap<String, String> = db::table("roles")
    .select(["name", "title"])
    .get::<(String, String)>()
    .await?
    .into_iter()
    .collect();
```

Your [own column types](database.md#mapping-rows-to-structs) work in `pluck`, `value`, and `FromRow` structs once they implement `db::Decode`. For rows whose columns you only know at run time, `into_query()` returns the compiled [`AnyQuery`](database.md#driver-neutral-connections), whose `select` returns `AnyRow`s.

<a name="aggregates"></a>
### Aggregates

`count` returns a `u64`. `min`, `max`, `sum`, and `avg` return the database's value for a column, or `None` when no row matches:

```rust
use laravel::numeric::Decimal;

let users = db::table("users").count().await?;
let highest: Option<i64> = db::table("users").max("votes").await?;
let revenue: Option<Decimal> = db::table("orders").filter(col("status").eq("paid")).sum("total").await?;
```

`avg` decodes into `f64` on every driver. A `sum` of integers decodes into `i64` or `Decimal`, and a sum of decimals into `Decimal`. When a query has `distinct`, groups, unions, or a limit, the aggregate works over the rows the query returns.

To count distinct values, select `col("user_id").count_distinct()`. It's an expression, so it also works in `having`:

```rust
let buyers: Option<i64> = db::table("orders")
    .select([col("user_id").count_distinct().alias("buyers")])
    .value("buyers")
    .await?;
```

<a name="chunking-and-streaming"></a>
### Chunking and streaming

When you need to work through thousands of rows, you don't want them all in memory at once. `chunk_by_id` returns a stream of pages of `size` rows, ordered by an integer key. Each page starts after the last key of the previous one, so the loop can safely update or delete the rows it reads:

```rust
use laravel::db::{self, col, values};
use laravel::stream::TryStreamExt;

let mut archived = 0;
let mut pages = db::table("users").filter(col("active").eq(false)).chunk_by_id::<User>(100, "id");
while let Some(users) = pages.try_next().await? {
    let ids: Vec<i64> = users.iter().map(|user| user.id).collect();
    archived += db::table("users").filter(col("id").is_in(&ids)).update(values! { archived: true }).await?;
}
```

The stream fetches each page when the loop asks for it, so the loop body can borrow and change local variables. The query must select the key column. To walk the keys from highest to lowest, pass `col("id").desc()` instead of `"id"`.

`lazy_by_id` takes the same arguments and hands you one row at a time, while still fetching a page per query:

```rust
let mut newest_first = db::table("users").lazy_by_id::<User>(500, col("id").desc());
while let Some(user) = newest_first.try_next().await? {
    // ...
}
```

`chunk(size)` pages with a limit and an offset instead, so the query needs an `order_by`. Use it only when the loop doesn't change which rows match.

`cursor` streams the rows of one query and holds its connection until the stream ends:

```rust
use laravel::stream::TryStreamExt;

let mut emails = db::table("users").select(["email"]).cursor::<String>();
while let Some(email) = emails.try_next().await? {
    // ...
}
```

<a name="select-statements"></a>
## Select statements

Without `select`, a query selects every column. `select` takes column names, each with an optional alias, and `add_select` adds to the list:

```rust
let users = db::table("users")
    .select(["id", "users.name as author"])
    .add_select(["email"])
    .distinct();
```

An array holds items of one type. To mix names and expressions, pass a tuple:

```rust
let totals = db::table("orders")
    .select(("user_id", col("total").sum().alias("lifetime_total")))
    .group_by(["user_id"]);
```

Laravel Omega quotes every table and column name, so a name can never run as SQL. A misspelled name fails when the database runs the query.

> [!WARNING]
> Quoting stops SQL injection, but a column name from a request can still read data it shouldn't. Ordering by `password`, for example, reveals the order of everyone's password hashes. Check request input against a list of allowed columns before you use it as a name.

<a name="conditions"></a>
## Conditions

<a name="comparing-columns-and-values"></a>
### Comparing columns and values

`filter` keeps the rows that meet a condition. Build a condition with `col` and a comparison method:

```rust
db::table("users").filter(col("votes").ge(100));
```

| Method | SQL |
| --- | --- |
| `eq`, `ne` | `=`, `<>` |
| `lt`, `le`, `gt`, `ge` | `<`, `<=`, `>`, `>=` |
| `like` | `like`, or `ilike` on PostgreSQL |
| `is_in` | `in (...)` |
| `is_null` | `is null` |
| `between` | `between ... and ...` |

The argument of a comparison is a value, so a string there is a bound parameter. To compare two columns, wrap the other column in `col` too:

```rust
db::table("posts").filter(col("updated_at").gt(col("created_at")));
```

`eq` and `ne` with `None` write `is null` and `is not null`, so comparing with an `Option` field matches what the field holds:

```rust
let manager_id: Option<i64> = None;
db::table("employees").filter(col("manager_id").eq(manager_id)); // where "manager_id" is null
```

`like` matches a pattern, ignoring case with each database's default settings. On PostgreSQL, it compiles to `ilike`.

<a name="combining-conditions"></a>
### Combining conditions

Combine conditions with `&` for `and`, `|` for `or`, and `!` for `not`. They group the way SQL does, so `a & b | c` means `(a and b) or c`. Use parentheses to group differently:

```rust
let posts = db::table("posts")
    .filter(col("published").eq(true))
    .filter(col("status").eq("featured") | (col("votes").ge(50) & col("created_at").gt(since)));
```

```sql
select * from "posts" where "published" = $1 and ("status" = $2 or ("votes" >= $3 and "created_at" > $4))
```

The right side of `&` and `|` can also be a boolean column or raw SQL:

```rust
db::table("posts").filter(col("votes").ge(50) & col("featured") | db::raw!("pinned_until > current_timestamp"));
```

Each `filter` call adds a condition that must also hold. An `or` inside one call never leaks into another, so a filter that a shared helper adds later always applies.

A condition is a value, so you can name it, pass it to a function, and build it in a loop. `db::any` and `db::all` combine a list of conditions:

```rust
let term = "%tay%";
let search = db::any([col("name").like(term), col("email").like(term)]);

db::table("users").filter(search);
```

`filter`, `having`, `db::any`, and `db::all` also take an `Option` of a condition, and `None` adds nothing. Use it for optional filters:

```rust
let role: Option<&str> = request_role.as_deref();
db::table("users").filter(role.map(|role| col("role").eq(role)));

let search = db::any([
    input.name.as_deref().map(|name| col("name").like(name)),
    input.email.as_deref().map(|email| col("email").like(email)),
]);
```

`db::any` skips the `None` items, so a search with only a name matches on the name. When every item is `None`, `db::any` matches no rows and `db::all` matches every row.

On a search form, you usually want an empty form to show everything. Collect the conditions first, and filter only when there are some:

```rust
let terms: Vec<Condition> = [
    input.name.as_deref().map(|name| col("name").like(name)),
    input.email.as_deref().map(|email| col("email").like(email)),
]
.into_iter()
.flatten()
.collect();

db::table("users").when(!terms.is_empty(), |query| query.filter(db::any(terms)));
```

<a name="lists-nulls-and-ranges"></a>
### Lists, nulls, and ranges

`is_in` takes an array, a `Vec`, a slice, or a reference to one:

```rust
let ids = vec![3, 7, 42];
db::table("users").filter(col("id").is_in(&ids));
db::table("posts").filter(!col("status").is_in(["draft", "archived"]));
```

An empty list matches no rows, and a negated empty list matches every row. Neither sends an empty `in ()` to the database.

`is_null` checks for NULL. Negate it for `is not null`:

```rust
db::table("users").filter(!col("email_verified_at").is_null());
```

Comparing with a NULL value, such as `col("team_id").eq(None::<i64>)`, also checks for NULL. When either side can be NULL, use `is_distinct_from` instead. It treats NULL as a value of its own, so NULL is distinct from every value and not from another NULL. `col("b").ne(2)` leaves out the rows where `b` is NULL, and `col("b").is_distinct_from(2)` keeps them. Negate it to match equal values, including two NULLs:

```rust
let manager_id: Option<i64> = input.manager_id;
db::table("teams").filter(col("manager_id").is_distinct_from(manager_id));
db::table("folders").filter(!col("parent_id").is_distinct_from(col("origin_parent_id")));
```

`between` takes an inclusive range. Its bounds can be values or columns:

```rust
db::table("users").filter(col("votes").between(1, 100));
db::table("patients").filter(col("weight").between(col("min_weight"), col("max_weight")));
```

<a name="subqueries-and-exists"></a>
### Subqueries and exists

A query works as a list in `is_in`, and as a single value anywhere a value goes:

```rust
let following = db::table("follows").select(["followed_id"]).filter(col("follower_id").eq(me));

let posts = db::table("posts").filter(col("user_id").is_in(following));

let largest = db::table("orders").select([col("total").max()]);
let big_spenders = db::table("orders").filter(col("total").eq(largest));
```

To put a subquery or a plain value on the left of a comparison, wrap it in `db::expr`:

```rust
let plan = db::table("plans").select(["name"]).filter(col("plans.id").eq(col("users.plan_id")));
let pro_users = db::table("users").filter(db::expr(plan).eq("Pro"));

let in_range = db::table("products").filter(db::expr(100).between(col("min_price"), col("max_price")));
```

To select a subquery's value as a column, name it with `alias`:

```rust
let posts = db::table("posts").select([col("*").count()]).filter(col("posts.user_id").eq(col("users.id")));
let users = db::table("users").select(("name", posts.alias("posts_count")));
```

`db::exists` is true when its query returns a row. Refer to the outer query's columns with `col`:

```rust
let with_orders = db::table("users")
    .filter(db::exists(db::table("orders").filter(col("orders.user_id").eq(col("users.id")))));
```

<a name="json-columns"></a>
### JSON columns

Use `->` in a column name to read inside a JSON column, and `[n]` for an array element:

```rust
db::table("users").filter(col("options->language").eq("en"));
db::table("users").filter(col("options->languages[0]").eq("en"));
db::table("users").filter(col("options->notifications->mentions").eq(true));
```

Compare with the type the document holds: a number for a JSON number, and a string for a JSON string. On SQLite, `col("options->size").eq("3")` doesn't match `{"size": 3}`. Keys in a path can contain letters, digits, `_`, and `-`.

Two methods check JSON values beyond equality. Negate each one with `!`:

| Method | True when |
| --- | --- |
| `json_contains(value)` | The value at the path contains `value`. A scalar matches an equal value or an equal array element. An array matches when every one of its elements is contained |
| `json_has_key()` | The last key of the path exists, even when it holds JSON null. An index such as `[1]` checks that the array has that element |

`json_length()` returns the length of the array at the path, to compare or select:

```rust
db::table("users").filter(col("options->languages").json_contains("en"));
db::table("users").filter(col("options->languages").json_contains(["en", "de"]));
db::table("users").filter(!col("options->theme").json_has_key());
db::table("users").filter(col("options->languages").json_length().gt(1));
```

`json_contains` takes a string, a number, a boolean, an array, or a `serde_json::Value`. It also works on a whole JSON column, without a path: `col("roles").json_contains("admin")`.

A selected JSON path decodes into a `String` on every driver when it holds text. Numbers and booleans come back as text on some drivers and as numbers on others, so compare them in a condition rather than selecting them.

<a name="dates"></a>
### Dates

`date`, `time`, `year`, `month`, and `day` take part of a date and time column, for comparison or selection:

```rust
use laravel::time::civil::Date;

let day: Date = "2026-10-31".parse()?;
db::table("orders").filter(col("created_at").date().eq(day));
db::table("orders").filter(col("created_at").year().eq(2026));
```

<a name="full-text-search"></a>
### Full-text search

`db::search(columns, terms)` is a condition that matches rows whose columns contain the terms. It runs on PostgreSQL, MySQL, and MariaDB, and the columns need a full-text index:

```rust
let developers = db::table("users").filter(db::search(["bio"], "web developer"));
let articles = db::table("articles").filter(db::search(["title", "body"], "rust -java").websearch());
```

PostgreSQL compiles the search to `to_tsvector(..) @@ plainto_tsquery(..)`, and MySQL to `match (..) against (..)`. A method on the search changes how the database reads the terms:

| Method | Driver | Terms |
| --- | --- | --- |
| `phrase()` | PostgreSQL | The words next to each other, in order |
| `websearch()` | PostgreSQL | Search engine syntax: quotes for a phrase, `or`, and `-` to exclude a word |
| `boolean()` | MySQL | `+` before a required word, `-` before an excluded one, and `*` after a prefix |
| `expanded()` | MySQL | The terms plus words from the best matches |
| `language(name)` | PostgreSQL | The text search configuration, `english` unless you set one |

A query with a method for the other driver fails when it runs. MySQL ignores `language`, because its full-text index chooses the parser.

Each database needs a full-text index on exactly the searched columns, with the same language on PostgreSQL. Create it with [`table.full_text`](schema.md#creating-indexes), such as `table.full_text(["title", "body"])` for `db::search(["title", "body"], ..)`. Without the index, PostgreSQL still runs the search but reads every row, and MySQL fails with error 1191.

The drivers match words differently. PostgreSQL stems words, so "running" finds "run". MySQL doesn't stem, so search for `run*` with `boolean()` to match word beginnings. MySQL also can't search rows that aren't committed yet, so a test that inserts rows inside its own transaction finds nothing there. Seed those rows outside the test's transaction, such as in a migration.

> [!WARNING]
> MySQL's `boolean()` mode fails with a syntax error on ordinary input such as `taylor@example.com` or `C++`. Use it only for terms your application writes. For text from a search box, use the default mode on MySQL, or `websearch()` on PostgreSQL, which accepts any input.

A search filters rows but doesn't order them. To put the most relevant rows first, pass the search to `order_by` as well:

```rust
let search = db::search(["title", "body"], "query builder");
let articles = db::table("articles").filter(search.clone()).order_by(search).limit(10);
```

`relevance()` returns the score as an expression, so you can select it or combine it with other orderings. A higher score means a better match. PostgreSQL scores with `ts_rank`, and MySQL with the score from `match .. against`:

```rust
let articles = db::table("articles")
    .select(("title", search.relevance().alias("score")))
    .filter(search.clone())
    .order_by(col("pinned").desc())
    .order_by(search);
```

Always order by the search when relevance matters. MySQL sometimes returns matches in relevance order without one, but other clauses can change that.

<a name="vector-similarity"></a>
### Vector similarity

Vector search finds rows by meaning rather than by matching words. You store an embedding for each row, such as the one an AI model returns for a piece of text, and then look for the rows closest to another embedding. Vector queries run on PostgreSQL with the [pgvector](https://github.com/pgvector/pgvector) extension and on MariaDB 11.7 or later. Pass embeddings as `&[f32]`.

`similar_to(column, embedding, min_similarity)` keeps the rows whose cosine similarity to the embedding is at least `min_similarity`, and orders the most similar first. Similarity runs from 0 to 1, where 1 means the same direction:

```rust
let documents: Vec<Document> = db::table("documents")
    .similar_to("embedding", &embedding, 0.4)
    .limit(10)
    .get()
    .await?;
```

For more control, `cosine_distance` is an expression you can select, filter, and order by. The distance is 1 minus the similarity:

```rust
let distance = col("embedding").cosine_distance(&embedding);
let documents = db::table("documents")
    .select(("title", distance.clone().alias("distance")))
    .filter(distance.clone().le(0.3))
    .order_by(distance)
    .limit(10);
```

Rows without an embedding have no distance. `similar_to` leaves them out, and `order_by` puts them last.

The embedding you search with must have as many dimensions as the column. PostgreSQL fails when it doesn't, but MariaDB returns no rows, so check the length before you search.

To store an embedding, wrap it in `db::vector`. An `Option` of one writes NULL for `None`:

```rust
db::table("documents")
    .insert(values! { title: "Napa Valley wineries", embedding: db::vector(&embedding) })
    .await?;

let embedding: Option<Vec<f32>> = None;
db::table("documents")
    .filter(col("id").eq(id))
    .update(values! { embedding: embedding.as_deref().map(db::vector) })
    .await?;
```

To read a vector back, decode it into `db::Vector`, or `Option<db::Vector>` for a nullable column. A `Vector` derefs to `[f32]`, so it works as a search embedding, and it writes as a value without `db::vector`:

```rust
use laravel::db::Vector;

let embedding: Option<Vector> = db::table("documents").filter(col("id").eq(id)).value("embedding").await?;
if let Some(embedding) = embedding {
    let related: Vec<Document> = db::table("documents")
        .similar_to("embedding", &embedding, 0.8)
        .limit(5)
        .get()
        .await?;
    db::table("archive").insert(values! { document_id: id, embedding: embedding }).await?;
}
```

<a name="raw-expressions"></a>
## Raw expressions

Sometimes you need SQL the builder doesn't model, such as a window function. `db::raw!` drops it in. Wrap a Rust variable in braces to bind it, as in [`db::query!`](database.md#captured-bindings), and spread a list with `{...name}`. A raw expression works as a condition, a value, a selected column, an ordering, or a table:

```rust
let (multiplier, minimum) = (1.5, 1000);
let seasons = [2025, 2026];

let ranked = db::table("players")
    .select(["name"])
    .add_select([db::raw!("rank() over (order by score desc)").alias("position")])
    .filter(db::raw!("score * {multiplier} > {minimum}"))
    .filter(db::raw!("season in ({...seasons})"))
    .order_by(db::raw!("score * {multiplier}").desc());
```

A raw ordering sorts ascending. Call `desc()` on it to sort descending, and leave the direction out of the SQL.

The template rules match `db::query!`, and `{{` and `}}` write literal braces. The builder wraps each fragment in parentheses when it combines it with other SQL, so `col("total") * db::raw!("1 - {rate}")` multiplies by the whole fragment.

For SQL that you build at run time, wrap it in `AssertSqlSafe` once you've checked that no user input ends up in it. The builder copies that SQL as written, without bindings, so it can use PostgreSQL's `?` JSON operators:

```rust
use laravel::db::sqlx::AssertSqlSafe;

let function = if latest { "max" } else { "min" };
db::table("posts").select([db::raw!(AssertSqlSafe(format!("{function}(created_at)"))).alias("at")]);
db::table("products").filter(db::raw!(AssertSqlSafe("tags ? 'sale'")));
```

<a name="joins"></a>
## Joins

`join`, `left_join`, and `right_join` take a table and a condition. The condition is like any other, so it can compare columns, compare with values, and group:

```rust
let lines = db::table("orders as o")
    .join("users as u", col("u.id").eq(col("o.user_id")))
    .left_join("refunds as r", col("r.order_id").eq(col("o.id")) & col("r.status").eq("approved"))
    .select(["o.id", "u.email", "r.amount as refunded"]);
```

`cross_join(table)` takes no condition. To join a query, give it an alias with `db::sub`:

```rust
let latest = db::table("posts")
    .select(("user_id", col("created_at").max().alias("last_posted_at")))
    .group_by(["user_id"]);

let authors = db::table("users")
    .join(db::sub(latest, "latest"), col("latest.user_id").eq(col("users.id")))
    .select(["users.name", "latest.last_posted_at"]);
```

`db::sub` also works in `db::table`, to select from a query.

<a name="unions"></a>
## Unions

`union` adds another query's rows without duplicates, and `union_all` keeps duplicates. The first query's ordering, limit, and offset apply to the combined rows:

```rust
let first = db::table("users").filter(col("first_name").is_null());

let users = db::table("users")
    .filter(col("last_name").is_null())
    .union(first)
    .order_by("id");
```

<a name="ordering-grouping-limit-and-offset"></a>
## Ordering, grouping, limit, and offset

`order_by` takes a column name, which sorts ascending, or an expression with a direction. Each call adds to the ordering:

```rust
db::table("users").order_by(col("created_at").desc()).order_by("name");
```

`db::random()` sorts rows in random order. `unordered` removes every ordering, so `order_by` calls after it start a new one:

```rust
let quote: Option<Quote> = db::table("quotes").order_by(db::random()).first().await?;

let newest = db::table("posts").order_by(col("created_at").desc());
let by_title = newest.clone().unordered().order_by("title");
```

To sort in a direction from a request, parse it into `Direction`. Parsing accepts `asc` and `desc` in any case and fails with a 400 error otherwise:

```rust
use laravel::db::Direction;

let direction: Direction = input.direction.parse()?;
db::table("users").order_by(col("name").order(direction));
```

`group_by` groups rows, and `having` keeps groups that meet a condition. Write the aggregate in `having` again rather than its select alias, because PostgreSQL can't refer to an alias there:

```rust
let busy_days = db::table("orders")
    .select((col("created_at").date().alias("day"), col("*").count().alias("orders")))
    .group_by([col("created_at").date()])
    .having(col("*").count().gt(100));
```

`limit` and `offset` limit and skip rows, and `for_page(page, per_page)` sets both, counting pages from 1:

```rust
db::table("users").order_by("id").for_page(3, 15); // limit 15 offset 30
```

To read the page from the request and link to the other pages, use `paginate` instead. [Pagination](pagination.md) covers it:

```rust
let users = db::table("users").order_by("id").paginate::<User>(15).await?;
```

<a name="conditional-clauses"></a>
## Conditional clauses

`when` applies clauses only when a condition is true. `when_some` applies them with the value of an `Option`:

```rust
let users = db::table("users")
    .when(only_verified, |query| query.filter(!col("email_verified_at").is_null()))
    .when_some(per_page, |query, per_page| query.limit(per_page));
```

For an optional filter, pass an `Option<Condition>` to `filter` instead. See [Combining conditions](#combining-conditions).

<a name="inserts"></a>
## Inserts

`db::values!` describes a row, with one `column: value` pair per column. Use a string key for a name that isn't a Rust identifier:

```rust
use laravel::db::{self, values};

db::table("users").insert(values! { name: "Taylor", email: "taylor@example.com", votes: 0 }).await?;
```

Pass an array or a `Vec` of rows to insert several in one statement. Every row must have the same columns. `insert` returns the number of rows inserted, and inserting an empty `Vec` runs no query:

```rust
db::table("users")
    .insert([
        values! { name: "Taylor", votes: 0 },
        values! { name: "Abigail", votes: 3 },
    ])
    .await?;
```

`insert_get_id` inserts one row and returns the value of its integer key column. Name the key column as the second argument:

```rust
let id = db::table("users").insert_get_id(values! { name: "Taylor" }, "id").await?;
```

PostgreSQL and SQLite read the key with `returning`. MySQL reports the row's auto-increment value, so the key column must be the table's auto-increment column.

`insert_or_ignore` skips rows that would violate a unique index. It returns the number of rows inserted.

`insert_using` inserts the rows that another query returns, in one statement. Its first argument names the columns to fill, in the order the query selects them. It returns the number of rows inserted:

```rust
let inactive = db::table("users").select(["id", "email"]).filter(col("active").eq(false));

db::table("archived_users").insert_using(["user_id", "email"], inactive).await?;
```

Each value is one bound parameter, and databases limit how many a statement can have: 65,535 on PostgreSQL and MySQL, and 32,766 on SQLite. Split a large insert into several calls.

<a name="upserts"></a>
### Upserts

`upsert` inserts rows, and updates the rows that already exist instead. Its second argument lists the columns that identify a row, and its third lists the columns to update from the incoming row:

```rust
db::table("flights")
    .upsert(
        [
            values! { departure: "Oakland", destination: "San Diego", price: 99 },
            values! { departure: "Chicago", destination: "New York", price: 150 },
        ],
        ["departure", "destination"],
        ["price"],
    )
    .await?;
```

The identifying columns need a unique index. PostgreSQL and SQLite need one on exactly those columns, while MySQL and MariaDB update a row that conflicts on any unique index. MySQL needs version 8.0.19 or later.

To compute the update from the existing row, pass `values!` as the third argument, and use `db::excluded(column)` for the incoming value. Prefix the existing row's columns with the table name, so PostgreSQL can tell them apart from the incoming ones:

```rust
db::table("page_views")
    .upsert(
        values! { path: "/", views: 1 },
        ["path"],
        values! { views: col("page_views.views") + db::excluded("views") },
    )
    .await?;
```

<a name="updates"></a>
## Updates

`update` changes the matching rows and returns how many changed. Values are expressions, so they can refer to columns:

```rust
db::table("users")
    .filter(col("id").eq(1))
    .update(values! { votes: col("votes") + 1, name: "Taylor" })
    .await?;
```

`increment` and `decrement` add to or subtract from one column:

```rust
db::table("users").filter(col("id").eq(1)).increment("votes", 5).await?;
db::table("accounts").filter(col("id").eq(from)).decrement("balance", amount).await?;
```

A JSON path key sets one key of a JSON column and leaves the rest:

```rust
db::table("users").filter(col("id").eq(1)).update(values! { "options->theme": "dark" }).await?;
```

The path's parent key must already exist. Setting `options->notifications->email` when there's no `notifications` key leaves the document unchanged.

`update_or_insert(attributes, values)` updates the rows that match `attributes`, or inserts a row with both when none match. It checks first and writes second, so two requests at the same moment can both insert. Use `upsert` when that matters.

An update or delete can't have joins, an ordering, a limit, or an offset. Filter with a subquery instead, such as `col("id").is_in(db::table(..))`.

<a name="deletes"></a>
## Deletes

`delete` removes the matching rows and returns how many it removed. `truncate` removes every row of the table and resets its auto-increment counter:

```rust
db::table("users").filter(col("votes").lt(10)).delete().await?;
db::table("sessions").truncate().await?;
```

On PostgreSQL, `truncate` also empties tables with foreign keys to this one.

<a name="pessimistic-locking"></a>
## Pessimistic locking

When two requests read and then change the same row, such as an account balance, one can overwrite the other. Locking prevents that. Inside a transaction, `lock_for_update` locks the selected rows until the transaction ends, and `shared_lock` stops other transactions from changing them. Locking queries always read from the writer. SQLite has no row locks, but it allows only one writer at a time, so retry its transactions with `db::transaction_with_attempts`:

```rust
db::transaction(async |_| {
    let balance: Decimal = db::table("accounts")
        .filter(col("id").eq(from))
        .lock_for_update()
        .value("balance")
        .await?
        .or_abort(404)?;
    // ...
    Ok(())
})
.await?;
```

Normally a query waits for rows that another transaction has locked. `skip_locked()` leaves those rows out instead, which lets several workers each claim different rows from one table, as a job queue does. `no_wait()` fails the query right away. Both lock for update when the query has no lock of its own. They need MySQL 8.0, or MariaDB 10.6 for `skip_locked`:

```rust
db::transaction(async |_| {
    let job: Option<Job> = db::table("jobs")
        .filter(col("reserved_at").is_null())
        .order_by("id")
        .skip_locked()
        .first()
        .await?;
    // ...
    Ok(())
})
.await?;
```

<a name="connections-and-transactions"></a>
## Connections and transactions

`db::table` runs on the default connection, and [scoped defaults](database.md#scoped-default-connections) apply. To use another connection, name it:

```rust
let signups = db::table("events")
    .connection("reporting")
    .filter(col("kind").eq("signup"))
    .count()
    .await?;
```

A connection you already hold, such as one from `db::connection("reporting")?`, starts queries with `table` too.

Inside `db::transaction`, every query on that connection joins the transaction. Write `db::table` as usual, and the queries commit or roll back together:

```rust
db::transaction(async |_| {
    db::table("accounts").filter(col("id").eq(from)).decrement("balance", &amount).await?;
    db::table("accounts").filter(col("id").eq(to)).increment("balance", &amount).await?;
    db::table("transfers").insert(values! { from_id: from, to_id: to, amount: &amount }).await?;
    Ok(())
})
.await?;
```

A [manual transaction](database.md#managing-a-transaction-yourself) joins only inside `tx.scope(async |tx| ..)`. To write outside an open transaction, start from `db::default_connection()?.outside_transaction().table(..)`.

Reads go to a reader and writes to the writer, as for [raw queries](database.md#read-and-write-connections). To read from the writer, call `use_write_connection()` on the query.

<a name="debugging"></a>
## Debugging

`to_sql` returns the select statement and bindings that a query would send to its connection, without running it:

```rust
let sql = db::table("users").filter(col("votes").gt(100)).to_sql()?;
assert_eq!(sql.text(), r#"select * from "users" where "votes" > $1"#); // On PostgreSQL.
println!("{:?}", sql.bindings());
```

Every query also reaches [query listeners](database.md#query-diagnostics). When a query can't compile, such as an insert whose rows have different columns, its error names the line of your code that ran it.
