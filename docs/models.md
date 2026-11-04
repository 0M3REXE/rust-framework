# Database: models

- [Introduction](#introduction)
- [Declaring models](#declaring-models)
    - [Table and column names](#table-and-column-names)
    - [Primary keys](#primary-keys)
    - [Timestamps](#timestamps)
- [Retrieving models](#retrieving-models)
    - [Chunking and streaming](#chunking-and-streaming)
- [Filtering with typed columns](#filtering-with-typed-columns)
- [Creating models](#creating-models)
    - [Fill structs](#fill-structs)
    - [Hashing passwords](#hashing-passwords)
    - [Required columns](#required-columns)
    - [Creating related models together](#creating-related-models-together)
    - [Building a create in steps](#building-a-create-in-steps)
    - [Finding or creating models](#finding-or-creating-models)
    - [Upserts](#upserts)
- [Updating models](#updating-models)
    - [Incrementing a column](#incrementing-a-column)
    - [Building an update in steps](#building-an-update-in-steps)
    - [Reloading from the database](#reloading-from-the-database)
- [Deleting models](#deleting-models)
- [Route model binding](#route-model-binding)
    - [Nested models](#nested-models)
- [Hooks](#hooks)
- [Events](#events)
    - [Muting events](#muting-events)
    - [Which writes run hooks and events](#which-writes-run-hooks-and-events)
- [Scopes](#scopes)
- [Logging users in](#logging-users-in)

Relationships between models have their own guide, [model relationships](model-relationships.md).

<a name="introduction"></a>
## Introduction

A model is a Rust struct that is a row of a table. Put `#[model]` on the struct, and each field becomes a column. A model query is the [query builder](queries.md) with the model attached, so every clause from that guide works on it, and `get` returns the model:

```rust
use laravel::model::model;
use laravel::time::Timestamp;

#[model]
#[derive(Clone, Debug)]
pub struct User {
    pub id: i64,
    pub name: String,
    pub email: String,
    pub votes: i64,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

let users: Vec<User> = User::query()
    .filter(User::votes.gt(100) & User::email.ends_with("@laravel.com"))
    .order_by(User::name)
    .get()
    .await?;
```

`User::votes` and `User::email` are [typed columns](#filtering-with-typed-columns). Comparing `User::votes` with a string doesn't compile, so a typo or a type mismatch fails the build instead of the query.

<a name="declaring-models"></a>
## Declaring models

`#[model]` goes on a struct with named fields, and every field is a column. A field's type decides how its column is read and written. `Json<T>`, `#[derive(db::Enum)]` enums, `PasswordHash`, `Decimal`, `Uuid`, `Ulid`, and the `laravel::time` types all work as column types, as they do with [`db::FromRow`](database.md).

<a name="table-and-column-names"></a>
### Table and column names

| Convention | Rule | Override |
| --- | --- | --- |
| Table | The struct's name in snake case, made plural: `BlogPost` is `blog_posts`, and `Category` is `categories` | `#[model(table = "people")]` |
| Key | The `id` field | `#[key]` on another field |
| Column | The field's name | `#[column("is_admin")]` on the field |
| Connection | The default connection | `#[model(connection = "reporting")]` |
| Route key | The key | `#[model(route_key = "slug")]` |

```rust
use laravel::str::Uuid;

#[model(table = "people", connection = "directory", route_key = "slug")]
#[derive(Clone, Debug)]
pub struct Person {
    #[key]
    pub uuid: Uuid,
    pub slug: String,
    #[column("is_admin")]
    pub admin: bool,
    #[default]
    pub votes: i64,
}
```

Mark a field `#[default]` when the database has a default for its column. A create that doesn't set the column leaves it out of the insert, and the created model holds the database's value.

`#[model]` adds associated functions and methods to the struct, such as `query`, `find`, `create`, `update`, and `delete`. A field with the same name as one of them, or as the builder methods `fill` and `quietly`, fails to compile. To keep a column named `query`, give the field another name and add `#[column("query")]`.

<a name="primary-keys"></a>
### Primary keys

The key field's type decides where a new row's key comes from:

| Key type | New keys |
| --- | --- |
| `i64`, `i32`, and the other integer types | The database assigns them, such as with an auto-incrementing column |
| `Uuid` | `create` generates a version 7 UUID, which sorts by creation time |
| `Ulid` | `create` generates a ULID |
| `String` | The create must set the key |

`User::find` takes the key's type, so `User::find("1")` doesn't compile for an `i64` key.

<a name="timestamps"></a>
### Timestamps

When a model has `created_at` and `updated_at` fields, `create` sets both, and every update sets `updated_at`. A create or an update that sets a timestamp itself keeps that value, so an import can keep the original times. The fields can be `Timestamp` or `Option<Timestamp>`. The times come from `laravel::now()`, so `app.travel(..)` in a test moves them. They're whole seconds, the precision of the columns that `table.timestamps()` creates, so the model holds the same time as the database.

A model query's `update`, `increment`, and `decrement` also set `updated_at`, unless the values set it. Its `upsert` sets both timestamps on new rows and `updated_at` on updated rows. Its `insert` sets no timestamps, and neither does a `db::table` query.

<a name="retrieving-models"></a>
## Retrieving models

The model's associated functions cover the common lookups:

```rust
let users = User::all().await?;
let user: Option<User> = User::find(1).await?;
let user: User = User::find_or_fail(1).await?;
let users: Vec<User> = User::find_many([1, 2, 3]).await?;
let taylor: Option<User> = User::first_where(User::email.eq("taylor@laravel.com")).await?;
```

`find` and its relatives match the model's key column, whatever its name. When no row has the key, `find_or_fail` fails with `model::ModelNotFound`. A handler that returns the error responds with a 404.

For anything else, start with `User::query()`. It returns a `db::Builder<User>` on the model's table and connection. These methods return models:

| Method | Returns |
| --- | --- |
| `get()` | `Vec<User>` |
| `first()` | `Option<User>` |
| `find(key)` | `Option<User>` |
| `find_or_fail(key)` | `User`, or a `ModelNotFound` error |
| `find_many(keys)` | `Vec<User>` |
| `sole()` | `User`, or a `db::RecordNotFound` or `db::MultipleRecordsFound` error |
| `paginate(per_page)`, `simple_paginate(per_page)`, `cursor_paginate(per_page, order)` | A page of users, with its relationships loaded. See [Pagination](pagination.md) |

The rest of the builder works unchanged. `count`, `exists`, and the aggregates return what they return on any query:

```rust
let active = User::query().filter(User::votes.gt(0)).count().await?;
```

On a model query, `pluck` and `value` take a [typed column](#filtering-with-typed-columns) and return values of the column's type, so `pluck(User::email)` returns a `Vec<String>`:

```rust
let emails = User::query().order_by(User::email).pluck(User::email).await?;
let email = User::query().filter(User::id.eq(1)).value(User::email).await?;
```

A model query always selects every column of the model, because the model needs them all. It has no `select`. Use `add_select` to add values after the model's columns, such as a subquery under an alias. To read other columns or map rows into another type, start the query with [`db::table`](queries.md#retrieving-rows) instead.

<a name="chunking-and-streaming"></a>
### Chunking and streaming

`cursor`, `chunk`, `chunk_by_id`, and `lazy_by_id` stream models instead of loading them all at once. `chunk_by_id` and `lazy_by_id` page by the model's integer key, so they take only a page size. Use them when the loop changes or deletes the rows it reads:

```rust
use laravel::stream::TryStreamExt;

let mut pages = User::query().filter(User::votes.eq(0)).chunk_by_id(100);
while let Some(users) = pages.try_next().await? {
    for user in users {
        user.delete().await?;
    }
}
```

`chunk`, `chunk_by_id`, and `lazy_by_id` load the query's [relationships](model-relationships.md#eager-loading) into each page. `cursor` reads one row at a time, so it can't load relationships, and a `cursor` query that calls `with` fails.

<a name="filtering-with-typed-columns"></a>
## Filtering with typed columns

`#[model]` adds one constant per field, such as `User::email`, of type `model::Column<User, String>`. A column works wherever the query builder takes a column name, such as `order_by`, `add_select`, `group_by`, and `pluck`. It names the column with its table, so it stays unambiguous in a join.

Its comparisons take only values that fit the column's type:

| Method | Columns | SQL |
| --- | --- | --- |
| `eq`, `ne`, `lt`, `le`, `gt`, `ge` | Every column | `=`, `<>`, `<`, `<=`, `>`, `>=` |
| `is_in(values)` | Every column | `in (...)`. An empty list matches no rows |
| `between(low, high)` | Every column | `between ... and ...` |
| `is_null()` | `Option<T>` columns | `is null` |
| `like(pattern)` | `String` and `Option<String>` columns | `like`, where `%` and `_` are wildcards |
| `starts_with`, `ends_with`, `contains` | `String` and `Option<String>` columns | `like`, where `%` and `_` in the text match only themselves |
| `asc()`, `desc()` | Every column | An ordering |

A column of type `T` compares with a `T`, a reference to one, or another column of type `T`. A `String` column also takes a `&str`. An integer column takes any integer type, and an `Option<T>` column also takes a `T`:

```rust
let posts = Post::query()
    .filter(Post::title.starts_with("Laravel") & Post::votes.ge(10))
    .filter(!Post::published_at.is_null())
    .filter(Post::updated_at.gt(Post::created_at))
    .order_by(Post::votes.desc())
    .get()
    .await?;
```

Comparisons return a `db::Condition`. Combine them with `&`, `|`, `!`, `db::any`, and `db::all`, with each other and with untyped conditions. For SQL that typed columns don't cover, use `col("..")` or `db::raw!`:

```rust
User::query().filter(User::votes.gt(100) & db::raw!("extract(dow from created_at) = 1"));
```

To give a condition a name and reuse it, write a [scope](#scopes).

<a name="creating-models"></a>
## Creating models

`create!` inserts a row and returns the model as the database stored it, with its key, its [timestamps](#timestamps), and its database defaults:

```rust
use laravel::model::create;

let post = create!(Post { title: "Hello", body, user: &user }).await?;
```

Each field sets the column of the same name. A name alone, such as `body`, takes the variable of that name, as in a Rust struct literal. A [`#[belongs_to]` relationship](model-relationships.md#belongs-to) takes the related model, by value or by reference, so `user: &user` sets `user_id` to the user's key.

A column takes a value of its type, or one of these:

| Column | Also takes |
| --- | --- |
| Every column | A reference, which it clones |
| `String` | A `&str` |
| `Option<T>` | A `T` |
| `Timestamp` and `Option<Timestamp>` | A `Zoned`, such as `laravel::now()` |
| `PasswordHash` | A `String` or `&str` password, which it [hashes](#hashing-passwords) |

On MariaDB, a create needs version 10.5 or later.

<a name="fill-structs"></a>
### Fill structs

A struct that derives `Fill` holds the columns that a request can write. `#[fills(Post)]` names the model, and each field fills the model's column of the same name. `..input` in `create!` fills the columns from one:

```rust
use laravel::model::{Fill, create};
use laravel::validation::{Valid, Validate};

#[derive(Deserialize, Validate, Fill)]
#[fills(Post)]
pub struct NewPost {
    #[validate(required, max_length = 255)]
    pub title: String,
    #[validate(required)]
    pub body: String,
}

pub async fn store(user: User, Valid(input): Valid<NewPost>) -> laravel::Result<Redirect> {
    let post = create!(Post { user: &user, ..input }).await?;

    Ok(Redirect::route(posts::show, &post))
}
```

The fields before `..input` replace its values, as in Rust's struct update syntax.

A column that the struct leaves out keeps its database default, so a request can't set `is_admin` unless a fill struct has that field. A field with no matching column fails to compile, and so does a field whose type can't fill its column.

Two field attributes change how a field fills:

- `#[fill(column = "nickname")]` fills a column with another name.
- `#[fill(skip)]` fills no column, for a form field such as `tag_ids` that you handle yourself.

<a name="hashing-passwords"></a>
### Hashing passwords

A `String` or `&str` that fills a `PasswordHash` column stores the password's hash, from `laravel::hash::make`. The plain password never reaches the database. Both a setter and a fill struct's `String` field hash the password.

<a name="required-columns"></a>
### Required columns

A column is required unless it's an `Option`, it has `#[default]`, it's a key that the database or `create` generates, or it's a timestamp. When `create!` leaves out a required column, the code doesn't compile:

```text
error[E0080]: evaluation panicked: can't create a `Post` without `user` (or `user_id`) and `title`
```

The message names `user` with `user_id`, because the `#[belongs_to]` relationship sets that column, as in `user: &user`.

`create!` skips the compile-time check when other code can set columns that the fields don't list:

- The model is declared `#[model(hooks)]`, because its [`creating` hook](#hooks) can set columns.
- The fields end with `..input`, because the [fill struct](#fill-structs) sets columns.
- The create goes through a relationship, such as `user.posts() { .. }`, because the relationship sets the foreign key.
- The fields end with a bare `..`.

The check then runs when you await the create. The create fails with the same message before it runs any query.

End the fields with a bare `..` when another argument sets the missing columns, such as the condition of [`first_or_create`](#finding-or-creating-models):

```rust
let user = User::first_or_create(User::email.eq(email), create!(User { name, password, .. })).await?;
```

<a name="creating-related-models-together"></a>
### Creating related models together

A field set to a related model's struct literal creates that model too. `create!` creates a `#[belongs_to]` parent before the row, and `#[has_one]`, `#[has_many]`, and `#[belongs_to_many]` models after it:

```rust
let user = create!(User {
    name: "Taylor",
    posts: [Post { title: "One" }, Post { title: "Two" }],
})
.await?;

let post = create!(Post { title: "Hello", user: User { name: "Abigail" } }).await?;
```

To create several rows of one model, list them. The list returns a `Vec` of the models, in order:

```rust
let posts = create!([Post { title: "One", user: &user }, Post { title: "Two", user: &user }]).await?;
```

Both forms insert every row in one transaction, so an error rolls back all of them. Inside `db::transaction`, they run in a savepoint, so the error rolls back only their rows. Each row runs its `creating` hook and dispatches `Created`.

`create!` treats a struct literal as a model to create. To give a column the value of a struct literal instead, put the value in parentheses.

<a name="building-a-create-in-steps"></a>
### Building a create in steps

`Post::create()` returns the builder that `create!` calls. The builder, `PostCreate`, has a setter for each column and each relationship. Use it when code decides which columns to set:

```rust
let mut create = Post::create().title(&input.title).user(&user);
if input.publish {
    create = create.published_at(laravel::now());
}
let post = create.await?;
```

A later setter replaces an earlier value for the same column. `.fill(input)` is the builder's `..input`, and a setter after it replaces its values.

<a name="finding-or-creating-models"></a>
### Finding or creating models

These two functions take a condition that finds an existing row, and the values for a new row. The values are a create, such as `create!(User { .. })` or `User::create()`, or a fill struct:

| Function | What it does |
| --- | --- |
| `first_or_create(condition, values)` | Returns the first row that meets `condition`, or creates a row |
| `update_or_create(condition, values)` | Sets the columns of `values` on the first row that meets `condition`, as an update does, or creates a row |

```rust
let user = User::first_or_create(User::email.eq(email), create!(User { name, password, .. })).await?;
```

A new row starts from the condition, so the create doesn't repeat `email`. The new row takes each comparison of a model column that the condition joins with `&`, such as `User::email.eq(email)`. `eq(None)` and `is_null()` give the column `NULL`. A value in `values` replaces the condition's value for the same column. Other parts of the condition, such as `|`, `gt`, and `like`, only find the row.

The bare `..` [skips the compile-time check](#required-columns) for required columns, because the condition sets `email`.

Both functions look for the row before they insert, so another request can insert the row in between. When a unique index covers the condition's columns, such as `email`, the second insert violates it. The function then returns or updates the row that the other request inserted. Without a unique index, both requests insert a row. Inside a transaction, the insert runs in a savepoint, so the violation doesn't end the transaction.

`update_or_create` doesn't recover from the violation when its create also creates related models, such as `posts: [..]`. It returns the database error instead.

<a name="upserts"></a>
### Upserts

`upsert` inserts several rows in one statement, from creates or fill structs. A row that conflicts on the `unique_by` columns updates the `updates` columns instead. Pass columns of one type as an array, or columns of several types as a tuple:

```rust
let rows = [
    create!(User { email: "taylor@laravel.com", name: "Taylor", votes: 10 }),
    create!(User { email: "abigail@laravel.com", name: "Abigail", votes: 4 }),
];
let affected = User::upsert(rows, [User::email], (User::name, User::votes)).await?;
```

A row with a new email is inserted, with both timestamps set. A row whose email already exists updates only `name`, `votes`, and `updated_at`. Its other columns and its `created_at` keep their values.

`upsert` runs no hooks and dispatches no events. It can't create related models, such as a parent in `user: User { .. }` or children in `posts: [..]`. A row that does fails before `upsert` runs any query. Pass a parent that exists, such as `user: &user`, or its foreign key. The `unique_by` columns need a unique index, as in the [query builder's `upsert`](queries.md#upserts).

`upsert` returns the number of affected rows. MySQL counts an updated row twice.

<a name="updating-models"></a>
## Updating models

`update!` sets columns on a model, then writes the columns that changed, plus `updated_at`:

```rust
use laravel::model::update;

update!(post { title: "New title" }).await?;
update!(post { published_at: laravel::now(), ..input }).await?;
```

The fields work as they do in `create!`, and `..input` takes a [fill struct](#fill-structs). A `#[belongs_to]` relationship takes the related model, so `update!(post { user: &other })` sets `user_id`. See [creating related models](model-relationships.md#creating-related-models).

When nothing changed, the update runs no query, no hook, and no event. After the update, the model holds the new values. If the write fails, the model keeps them, and `refresh` reloads its row.

To update many rows at once, use the query builder: `User::query().filter(..).update(values! { .. })`.

<a name="incrementing-a-column"></a>
### Incrementing a column

`+=` and `-=` add and subtract in the database, as `views = views + 1`, so concurrent increments don't overwrite each other. The update then applies the same change to the model:

```rust
update!(post { views += 1 }).await?;
update!(account { balance -= amount }).await?;
```

`+=` and `-=` work on integer, float, and `Decimal` columns. `increment` and `decrement` do the same for any column whose type adds and subtracts:

```rust
post.increment(Post::views, 1).await?;
```

<a name="building-an-update-in-steps"></a>
### Building an update in steps

`post.update()` returns the builder that `update!` calls. The builder, `PostUpdate`, has a setter for each column, and `fill`, `increment`, and `decrement`:

```rust
let mut update = post.update().title(&input.title);
if input.unpublish {
    update = update.published_at(None);
}
update.await?;
```

<a name="reloading-from-the-database"></a>
### Reloading from the database

`fresh` reads the model's row again and returns it, or `None` when the row is gone. `refresh` replaces the model with its row, and loads its loaded [relationships](model-relationships.md#eager-loading) again, with one query each. It fails with `ModelNotFound` when the row is gone, and leaves the model as it was:

```rust
let latest: Option<User> = user.fresh().await?;
user.refresh().await?;
```

<a name="deleting-models"></a>
## Deleting models

`delete` deletes the model's row. It takes the model by value, so you can't use the deleted model again:

```rust
user.delete().await?;
```

`destroy` deletes the models with the given keys and returns how many it deleted. It skips keys with no row. Each model's [hooks](#hooks) and [events](#events) run, as with `delete`:

```rust
let deleted = User::destroy([1, 2, 3]).await?;
```

To delete many rows without loading them, use the query builder: `User::query().filter(..).delete()`.

<a name="route-model-binding"></a>
## Route model binding

A handler can take a model as an argument. The route parameter named after the model, in snake case, holds its route key: `{user}` for `User`, and `{blog_post}` for `BlogPost`:

```rust
route.get("/users/{user}", users::show);
route.get("/people/{person}", people::show); // #[model(route_key = "slug")] binds by slug

pub async fn show(user: User) -> laravel::Result<Response> {
    inertia::render("Users/Show", props! { user })
}
```

A route key that doesn't parse, such as `/users/taylor` for an `i64` key, is a 404. So is a route key with no row.

A model implements [`RouteModel`](routing.md#records-in-route-parameters). The handler argument, `Bound<User>`, `request.model::<User>("..")`, and a form type's `#[validate(authorize(.., route("user")))]` share one lookup per request, so a policy check and the handler read the row once:

```rust
#[derive(Deserialize, Validate, Fill)]
#[fills(Post)]
#[validate(authorize(PostPolicy::update, route("post")))]
pub struct UpdatePost {
    #[validate(required)]
    pub title: String,
}

pub async fn update(mut post: Post, Valid(input): Valid<UpdatePost>) -> laravel::Result<Redirect> {
    update!(post { ..input }).await?;

    Ok(Redirect::back())
}
```

A model is also a route parameter, by its route key, so `url::route` and `Redirect::route` take it in place of its key:

```rust
Redirect::route(posts::show, &post) // "/posts/42", or "/posts/hello-world" with route_key = "slug"
```

To bind two parameters of one model type, such as `/users/{user}/friends/{friend}`, take one as `user: User` and find the other with `request.model::<User>("friend")`.

<a name="nested-models"></a>
### Nested models

In a route such as `/users/{user}/posts/{post}`, the post binds only when it belongs to the user. `Post` declares a [`#[belongs_to]` relationship](model-relationships.md#belongs-to) to `User`, so the post's `user_id` must hold the user's key. Another user's post is a 404, the same as a missing one:

```rust
route.get("/users/{user}/posts/{post}", posts::show);

pub async fn show(user: User, post: Post) -> laravel::Result<Response> {
    inertia::render("Posts/Show", props! { user, post })
}
```

A route with no parameter for the parent, such as `/posts/{post}`, binds any post. To bind any post on a nested route, call `without_scoped_bindings` on the route, or on a group before `group`:

```rust
route.get("/users/{user}/posts/{post}", posts::show).without_scoped_bindings();
```

<a name="hooks"></a>
## Hooks

Hooks run before a write. A hook can change what's written, or return an error to stop the write, and the caller gets the error. Declare the model `#[model(hooks)]` and implement `Hooks`. Every method has a default that does nothing, so implement only the ones you need:

```rust
use laravel::model::{Changes, Draft, Hooks, model};
use laravel::str::Str;

#[model(hooks)]
#[derive(Clone)]
pub struct Post {
    pub id: i64,
    pub title: String,
    pub slug: String,
    pub locked: bool,
}

impl Hooks for Post {
    async fn creating(post: &mut Draft<Self>) -> laravel::Result<()> {
        if let Some(slug) = post.get(Post::title).map(|title| title.slug()) {
            post.set(Post::slug, slug);
        }
        Ok(())
    }

    async fn updating(&mut self, changes: &Changes<Self>) -> laravel::Result<()> {
        if changes.has(Post::title) {
            laravel::abort_if(self.locked, 409)?;
            self.slug = self.title.slug();
        }
        Ok(())
    }

    async fn deleting(&self) -> laravel::Result<()> {
        laravel::abort_if(self.locked, 409)
    }
}
```

| Hook | Receives | Runs |
| --- | --- | --- |
| `creating` | The `Draft` of the columns about to be inserted | Before an insert |
| `updating` | The model with its changes, and the `Changes` with the old values | Before an update. Changes the hook makes to the model are written too |
| `deleting` | The model | Before the delete |

The slug above needs both hooks. `creating` sets it from the new row's title, and `updating` sets it again when the title changes.

`creating` receives a `Draft` instead of the model, because there's no model until the row is inserted. The draft holds the values that the create sets, the foreign key of the relationship it goes through, and the comparisons that a [find-or-create](#finding-or-creating-models) condition makes with typed columns, such as `Post::title.eq(title)`. These `Draft` methods read and change it:

| Method | What it does |
| --- | --- |
| `get(Post::title)` | Returns the value the insert gives the column, or `None` when the insert leaves the column out |
| `set(Post::slug, value)` | Inserts `value` into the column |

<a name="events"></a>
## Events

Each write of one model dispatches an [event](events.md) after the write. A listener takes `Event<Created<User>>`, `Event<Updated<User>>`, or `Event<Deleted<User>>` from `laravel::model`:

```rust
use laravel::event::{Event, listener};
use laravel::model::{Created, Updated};

#[listener(after_commit)]
async fn send_welcome(event: Event<Created<User>>, mailer: Inject<Mailer>) -> laravel::Result<()> {
    mailer.welcome(&event.model).await
}

#[listener]
async fn reverify(event: Event<Updated<User>>) -> laravel::Result<()> {
    if event.changes.has(User::email) {
        let previous: &str = event.changes.old(User::email);
        // ...
    }
    Ok(())
}
```

Each event has a `model` field. `Created` holds the row as the database stored it, and `Deleted` holds the model whose row is gone.

`Updated` also has `changes`, the columns whose values changed, including `updated_at`:

- `changes.has(User::email)` returns whether the column changed.
- `changes.old(User::email)` and `changes.new(User::email)` return the column's value before and after the update, as the column's type.
- Iterating `changes` gives each changed column as a `Change`, with its `column` name and its `old` and `new` values. Use it to write an audit log.

A listener's error reaches the code that wrote the model, after the write. Inside `db::transaction`, a `#[listener(after_commit)]` listener waits for the commit, and doesn't run after a rollback.

<a name="muting-events"></a>
### Muting events

`model::without_events` runs a future without dispatching model events. A seeder uses it to insert rows without sending email. Hooks still run, so a slug that `creating` sets is still written:

```rust
use laravel::model;

model::without_events(async {
    create!(User { ..admin }).await?;
    Ok::<_, laravel::Error>(())
})
.await?;
```

To mute the events of one write, call `quietly` on its create or update, or call `delete_quietly`. On a create with related models, `quietly` mutes the events of every row:

```rust
create!(Post { ..input }).quietly().await?;
update!(post { views += 1 }).quietly().await?;
post.delete_quietly().await?;
```

<a name="which-writes-run-hooks-and-events"></a>
### Which writes run hooks and events

Hooks and events run for writes of one model. Query writes and `upsert` change rows without reading them as models, so they run neither:

| Write | Hooks | Event |
| --- | --- | --- |
| Creates, including `create!`, lists, related models, `create_many`, and creates through a relationship | `creating` for each row | `Created` for each row |
| `first_or_create` and `update_or_create` | `creating` when they insert, `updating` when they update | `Created` when they insert, `Updated` when they change a row |
| Updates, including `update!`, `increment`, and `decrement` | `updating` | `Updated` |
| `delete` and `destroy` | `deleting` | `Deleted` for each model |
| `upsert`, and the query writes `insert`, `update`, and `delete` | None | None |

An update with no changes runs no query, no hook, and no event.

<a name="scopes"></a>
## Scopes

A scope is a function that returns a condition. Conditions combine with `&`, `|`, and `!`, and they work in `filter`, in `has_where`, and in relationship queries:

```rust
use laravel::db::Condition;

impl User {
    pub fn popular() -> Condition {
        User::votes.gt(100)
    }

    pub fn of_type(kind: &str) -> Condition {
        User::kind.eq(kind)
    }
}

let admins = User::query().filter(User::popular() & User::of_type("admin")).get().await?;
let posts = Post::query().has_where(Post::user, User::popular()).get().await?;
```

`#[model]` already adds a constant for each column, so a scope can't have a column's name. Name the scope for a `published` column `is_published`, not `published`.

A scope that orders or limits takes the query and returns it:

```rust
use laravel::db::Builder;

impl Post {
    pub fn trending(query: Builder<Post>) -> Builder<Post> {
        query.filter(Post::votes.gt(10)).order_by(Post::votes.desc()).limit(10)
    }
}

let posts = Post::trending(Post::query()).get().await?;
```

To limit a query to one team's documents, pass the team to a scope. Call the scope in each query that needs it:

```rust
impl Document {
    pub fn for_team(team: &Team) -> Condition {
        Document::team_id.eq(team.id)
    }
}

let documents = Document::query().filter(Document::for_team(&team)).get().await?;
```

<a name="logging-users-in"></a>
## Logging users in

A model that derives `Authenticatable` logs in with the session guard through `model::Users`, with no provider of your own:

```rust
use laravel::auth::Authenticatable;
use laravel::hash::PasswordHash;
use laravel::model::{self, model};

#[model]
#[derive(Clone, Debug, Authenticatable)]
pub struct User {
    pub id: i64,
    pub email: String,
    pub password: PasswordHash,
    pub remember_token: Option<String>,
}

Application::configure().with_auth(|auth, _| {
    auth.session::<model::Users<User>>();
});
```

`model::Users` finds users by key and by their `email` column, and writes new passwords as `update!` does. The [authentication guide](authentication.md#your-user-provider) covers the details.
