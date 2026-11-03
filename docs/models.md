# Database: models

- [Introduction](#introduction)
- [Declaring models](#declaring-models)
    - [Conventions](#conventions)
    - [Keys](#keys)
    - [Timestamps](#timestamps)
- [Retrieving models](#retrieving-models)
    - [Chunking and streaming](#chunking-and-streaming)
- [Typed columns](#typed-columns)
- [Creating models](#creating-models)
    - [Fill structs](#fill-structs)
    - [Passwords](#passwords)
    - [Finding or creating](#finding-or-creating)
    - [Upserts](#upserts)
- [Updating models](#updating-models)
    - [Incrementing](#incrementing)
    - [Reloading](#reloading)
- [Deleting models](#deleting-models)
- [Route model binding](#route-model-binding)
- [Events](#events)
    - [Muting events](#muting-events)
- [Hooks](#hooks)
- [Scopes](#scopes)
    - [Local scopes](#local-scopes)
    - [Global scopes](#global-scopes)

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

`User::votes` and `User::email` are typed columns. Comparing `User::votes` with a string doesn't compile, so a typo or a type mismatch fails the build instead of the query.

<a name="declaring-models"></a>
## Declaring models

`#[model]` goes on a struct with named fields. It reads every field as a column, and it decodes each field from the row with [`db::Decode`](database.md), the same codecs that `db::FromRow` uses. A field's type is how its column is read and written. `Json<T>`, `#[derive(db::Enum)]` enums, `PasswordHash`, `Decimal`, `Uuid`, `Ulid`, and the `laravel::time` types all work as column types.

<a name="conventions"></a>
### Conventions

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

Mark a field `#[default]` when the database has a default for its column. A [fill struct](#fill-structs) without that field leaves the column out of the insert, and the created model holds the database's value.

`#[model]` adds methods named `query`, `all`, `find`, `find_or_fail`, `find_many`, `first_where`, `create`, `create_quietly`, `destroy`, `first_or_create`, `create_or_first`, `update_or_create`, `upsert`, `update`, `update_quietly`, `update_with`, `update_with_quietly`, `increment`, `increment_quietly`, `delete`, `delete_quietly`, `fresh`, `refresh`, and `load`. A field with one of those names is a compile error. To keep a column named `query`, give the field another name and add `#[column("query")]`.

<a name="keys"></a>
### Keys

The key field's type decides where a new row's key comes from:

| Key type | New keys |
| --- | --- |
| `i64`, `i32`, and the other integer types | The database assigns them, such as with an auto-incrementing column |
| `Uuid` | `create` generates a version 7 UUID, which sorts by creation time |
| `Ulid` | `create` generates a ULID |
| `String` | The fill struct must set the key |

`User::find` takes the key's type, so `User::find("1")` doesn't compile for an `i64` key.

<a name="timestamps"></a>
### Timestamps

When a model has `created_at` and `updated_at` fields, `create` sets both, and `update`, `update_with`, and `increment` set `updated_at`. The fields can be `Timestamp` or `Option<Timestamp>`. The times come from `laravel::now()`, so `app.travel(..)` in a test moves them.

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

`find` and its relatives match the model's key column, whatever its name. When no row has the key, `find_or_fail` fails with `model::ModelNotFound`, which responds with a 404 when a handler returns it. Its message names the model and the key, as in ``no `User` has the key `3` ``.

For anything else, start with `User::query()`. It returns `db::Builder<User>`, on the model's table and connection. These methods return models:

| Method | Returns |
| --- | --- |
| `get()` | `Vec<User>` |
| `first()` | `Option<User>` |
| `find(key)` | `Option<User>` |
| `find_or_fail(key)` | `User`, or a `ModelNotFound` error |
| `find_many(keys)` | `Vec<User>` |
| `sole()` | `User`, or a `db::RecordNotFound` or `db::MultipleRecordsFound` error |

The rest of the builder works unchanged. `count`, `exists`, and the aggregates return what they return on any query:

```rust
let active = User::query().filter(User::votes.gt(0)).count().await?;
```

On a model query, `pluck` and `value` take a [typed column](#typed-columns) of the model and return values of the column's type:

| Method | `User::email`, a `String` column | `User::nickname`, an `Option<String>` column |
| --- | --- | --- |
| `pluck(column)` | `Vec<String>` | `Vec<Option<String>>`, with `None` for each NULL |
| `value(column)` | `Option<String>`, `None` when no row matches | `Option<Option<String>>`, `Some(None)` when the first row holds NULL |

```rust
let emails = User::query().order_by(User::email).pluck(User::email).await?;
let nickname = User::query().filter(User::id.eq(1)).value(User::nickname).await?.flatten();
```

To pluck an expression or another table's column, use `db::table` with [`pluck::<T>(column)`](queries.md#retrieving-rows).

To map a model query's rows into another type, use `db::table` with `get::<T>()` instead. A model derives `db::FromRow`, so `db::table("users").get::<User>()` also returns models.

<a name="chunking-and-streaming"></a>
### Chunking and streaming

`cursor`, `chunk`, `chunk_by_id`, and `lazy_by_id` stream models. `chunk_by_id` and `lazy_by_id` page by the model's key, which must be an integer, so they take only a page size. `chunk`, `chunk_by_id`, and `lazy_by_id` load the query's relations into each page with one query per relation. `cursor` reads one row at a time, so it can't load relations, and a query with `with` fails:

```rust
use laravel::stream::TryStreamExt;

let mut pages = User::query().filter(User::votes.eq(0)).chunk_by_id(100);
while let Some(users) = pages.try_next().await? {
    for user in users {
        user.delete().await?;
    }
}
```

<a name="typed-columns"></a>
## Typed columns

`#[model]` adds one constant per field, such as `User::email`, of type `model::Column<User, String>`. A column works wherever the query builder takes a column name, such as `order_by`, `add_select`, `group_by`, and `pluck`. It compiles to the column with its table, as in `"users"."email"`, so it stays unambiguous in a join.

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

A column of type `T` compares with a `T`, a reference to one, or another column of type `T`. A `String` column also takes `&str`, an integer column takes any integer type, and an `Option<T>` column also takes a `T`:

```rust
let posts = Post::query()
    .filter(Post::title.starts_with("Laravel") & Post::votes.ge(10))
    .filter(!Post::published_at.is_null())
    .filter(Post::updated_at.gt(Post::created_at))
    .order_by(Post::votes.desc())
    .get()
    .await?;
```

Comparisons return a `db::Condition`, so `&`, `|`, `!`, `db::any`, and `db::all` combine them with each other and with untyped conditions. Use `col("..")` or `db::raw!` for SQL that typed columns don't cover:

```rust
User::query().filter(User::votes.gt(100) & db::raw!("extract(dow from created_at) = 1"));
```

<a name="creating-models"></a>
## Creating models

<a name="fill-structs"></a>
### Fill structs

`create` takes a struct that derives `Fill`. `#[fill(User)]` names the model, and each field fills the model's column of the same name:

```rust
use laravel::model::Fill;
use laravel::validation::{Valid, Validate};

#[derive(Deserialize, Validate, Fill)]
#[fill(User)]
pub struct Register {
    #[validate(required, max_length = 255)]
    pub name: String,
    #[validate(required, email)]
    pub email: String,
    #[validate(required, min_length = 8)]
    pub password: String,
}

pub async fn store(Valid(input): Valid<Register>) -> laravel::Result<Redirect> {
    let user = User::create(input).await?;

    Ok(Redirect::route(users::show, &user))
}
```

`create` inserts the struct's fields, sets the [timestamps](#timestamps) and a generated [key](#keys), and returns the row as the database stored it, with its key and its database defaults.

The fill struct is the list of columns that a request can write. A column that the struct leaves out keeps its database default, so a request can't set `is_admin` unless a fill struct has that field. A field with no matching column fails to compile, and so does a field whose type can't fill its column. To fill a column under another field name, add `#[fill(column = "nickname")]` to the field. To keep a form field that fills no column, such as `tag_ids`, add `#[fill(skip)]` to the field.

To insert a value that doesn't come from the request, such as the signed-in user's key, call `set` before awaiting `create`. A value from `set` replaces the struct's value for the same column, and the [`saving` hook](#hooks) sees it:

```rust
pub async fn store(user: User, Valid(input): Valid<NewPost>) -> laravel::Result<Redirect> {
    let post = Post::create(input).set(Post::user_id, user.id).await?;

    Ok(Redirect::route(posts::show, &post))
}
```

A fill struct is a plain struct, so a seeder or a test can build one directly:

```rust
let user = User::create(Register {
    name: "Taylor".into(),
    email: "taylor@laravel.com".into(),
    password: "secret".into(),
})
.await?;
```

<a name="passwords"></a>
### Passwords

A `String` field fills a `PasswordHash` column with the password's hash, from `laravel::hash::make`. The plain password never reaches the database.

<a name="finding-or-creating"></a>
### Finding or creating

These functions take a condition that finds an existing row and a fill struct for a new one:

| Function | What it does |
| --- | --- |
| `first_or_create(condition, input)` | Returns the first row that meets `condition`, or creates one from `input` |
| `create_or_first(condition, input)` | Creates a row from `input`. When the insert violates a unique index, it returns the first row that meets `condition` instead |
| `update_or_create(condition, input)` | Updates the first row that meets `condition` with `input`, or creates one from `input` |

`first_or_create` and `update_or_create` check, then write. Two requests that run at the same time can both find no row and both insert. When a unique index guards the column, use `create_or_first`, which inserts first and so has no such gap:

```rust
let user = User::create_or_first(User::email.eq(&input.email), input).await?;
```

Inside a transaction, `create_or_first` inserts in a savepoint, so a unique violation doesn't end the transaction.

<a name="upserts"></a>
### Upserts

`upsert` inserts several fill structs in one statement. A row that conflicts on the `unique_by` columns updates the `updates` columns instead. Pass one column type as an array, or several as a tuple:

```rust
User::upsert(rows, [User::email], (User::name, User::votes)).await?;
```

`upsert` sets the timestamps on new rows and `updated_at` on updated ones. PostgreSQL and SQLite need a unique index on exactly the `unique_by` columns.

<a name="updating-models"></a>
## Updating models

`update` takes a closure that changes the model, and `update_with` takes a fill struct:

```rust
pub async fn update(mut user: User, Valid(input): Valid<UpdateProfile>) -> laravel::Result<Redirect> {
    user.update_with(input).await?;

    Ok(Redirect::back())
}

user.update(|user| user.votes += 1).await?;
user.update(|user| user.nickname = None).await?;
```

Both read each column's value, apply the change to the model, and read them again. They write only the columns whose values changed, plus `updated_at`, and set `updated_at` on the model. When nothing changed, they run no query.

If the write fails, the model keeps the change and the row doesn't. Load the row again with `refresh` when you need them to agree.

To update many rows at once, use the query builder: `User::query().filter(..).update(values! { .. })`.

<a name="incrementing"></a>
### Incrementing

`increment` adds an amount in the database, as `votes = votes + 5`, so concurrent increments don't overwrite each other. It then adds the same amount to the model. Pass a negative amount to subtract:

```rust
user.increment(User::votes, 5).await?;
user.increment(User::votes, -1).await?;
```

<a name="reloading"></a>
### Reloading

`fresh` reads the model's row again and returns it, or `None` when the row is gone. `refresh` replaces the model with its row, and fails with `ModelNotFound` when the row is gone:

```rust
let latest: Option<User> = user.fresh().await?;
user.refresh().await?;
```

<a name="deleting-models"></a>
## Deleting models

`delete` deletes the model's row. It takes the model by value, so the deleted model can't be used again:

```rust
user.delete().await?;
```

`destroy` deletes the rows with the given keys and returns how many it deleted. It loads each model and deletes it by its key, so keys with no row are skipped:

```rust
let deleted = User::destroy([1, 2, 3]).await?;
```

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

A route key that doesn't parse, such as `/users/taylor` for an `i64` key, and a route key with no row are both a 404.

A model implements [`RouteModel`](routing.md#records-in-route-parameters), so the handler argument, `Bound<User>`, `request.model::<User>("..")`, and a form type's `#[validate(authorize(.., route("user")))]` share one lookup per request. A policy check and the handler read the row once:

```rust
#[derive(Deserialize, Validate, Fill)]
#[fill(Post)]
#[validate(authorize(PostPolicy::update, route("post")))]
pub struct UpdatePost {
    #[validate(required)]
    pub title: String,
}

pub async fn update(mut post: Post, Valid(input): Valid<UpdatePost>) -> laravel::Result<Redirect> {
    post.update_with(input).await?;

    Ok(Redirect::back())
}
```

A nested model binds only when it belongs to the model of an earlier parameter. In `/users/{user}/posts/{post}`, `Post`'s `#[belongs_to] user: BelongsTo<User>` relation names `User`, whose parameter is `{user}`, so the post's lookup also requires `posts.user_id` to hold the user's key. Another user's post is a 404, the same as a missing one. The lookup finds the user through its own binding, so a slug route key works, and the handler's `user: User` argument shares that row:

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

A model is also a route parameter, by its route key, so `url::route` and `Redirect::route` take it in place of its key:

```rust
Redirect::route(posts::show, &post) // "/posts/42", or "/posts/hello-world" with route_key = "slug"
```

To bind two parameters of one model type, such as `/users/{user}/friends/{friend}`, take one as `user: User` and find the other with `request.model::<User>("friend")`.

<a name="events"></a>
## Events

Writing one model dispatches an [event](events.md) after the write. A listener takes `Event<Created<User>>`, `Event<Updated<User>>`, or `Event<Deleted<User>>` from `laravel::model`:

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

Each event has a `model` field. `Created` holds the row as the database stored it, and `Deleted` holds the model whose row is gone. `Updated` also has `changes`, the columns whose values changed. `changes.has(User::email)` tells whether a column changed. `changes.old(User::email)` returns the column's value before the update, and `changes.new(User::email)` its value after, each as the column's type, such as `&String`. A column that didn't change has the same value in both. Iterating `changes` gives each changed column as a `Change` with its `column` name and its `old` and `new` values as `db::Value`, such as to write an audit log. When `update` moves `updated_at`, `changes` includes it.

A listener's error reaches the code that wrote the model, after the write. Inside `db::transaction`, a plain listener runs at once, and a `#[listener(after_commit)]` listener waits for the commit and doesn't run after a rollback.

This table lists what each write runs:

| Write | Hook | Event |
| --- | --- | --- |
| `create`, `create_many`, and `create` through a relation, such as `user.posts().create(..)` | `saving` | `Created` |
| `first_or_create`, `create_or_first`, and `update_or_create` | `saving` when they insert, `updating` then `saving` when they update | `Created` when they insert, `Updated` when they change a row |
| `update`, `update_with`, and `increment` | `updating`, then `saving` | `Updated`, unless nothing changed |
| `delete` and `destroy` | `deleting` | `Deleted` for each model |
| `upsert`, and the query writes `insert`, `update`, and `delete` | None | None |

`update` or `update_with` with no changes runs no query, no hook, and no event. Query writes and `upsert` change rows without reading them as models, so they run neither hooks nor events.

<a name="muting-events"></a>
### Muting events

`model::without_events` runs a future without dispatching model events. A seeder uses it to insert rows without sending email. Hooks still run, so a slug that `saving` sets is still written:

```rust
use laravel::model;

model::without_events(async {
    User::create(admin).await?;
    Ok::<_, laravel::Error>(())
})
.await?;
```

Work that the future starts with `tokio::spawn` dispatches events as usual.

To mute the events of one write, call its quiet form: `create_quietly`, `update_quietly`, `update_with_quietly`, `increment_quietly`, or `delete_quietly`. A relationship query also has `create_quietly`:

```rust
post.increment_quietly(Post::views, 1).await?;
```

<a name="hooks"></a>
## Hooks

Hooks run before a write. A hook can change what's written, or return an error to stop the write. Declare the model `#[model(hooks)]` and implement `Hooks`. Every method has a default that does nothing, so implement only the ones you need. A model without `hooks` gets the defaults from the macro:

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
    async fn saving(post: &mut Draft<Self>) -> laravel::Result<()> {
        if let Some(slug) = post.get(Post::title).map(|title| title.slug()) {
            post.set(Post::slug, slug);
        }
        Ok(())
    }

    async fn updating(&mut self, changes: &Changes<Self>) -> laravel::Result<()> {
        laravel::abort_if(self.locked && changes.has(Post::title), 409)
    }

    async fn deleting(&self) -> laravel::Result<()> {
        laravel::abort_if(self.locked, 409)
    }
}
```

| Hook | Receives | Runs |
| --- | --- | --- |
| `updating` | The model with its changes, and the `Changes` | Before an update. Changes the hook makes to the model are written too |
| `saving` | The `Draft` of the columns about to be written | Before an insert, and before an update after `updating` |
| `deleting` | The model | Before the delete |

`saving` receives a `Draft` rather than the model, because there's no model until the row is inserted. For `create`, the draft holds the fill struct's values and, through a relation, the foreign key. A fill struct can leave out columns that the database fills, such as the key and `#[default]` columns. For an update, the draft holds the columns that changed, so the hook above sets the slug only when the title changes.

`draft.get(Post::title)` returns the value the write gives a column, or `None` when the write leaves the column alone. `draft.set(Post::slug, ..)` writes a column, and on an update also sets the model's field, so the model matches its row. `draft.is_creating()` is `true` for an insert. On an update, `draft.model()` returns the model with its changes, to read columns the update doesn't write. The key and the timestamps aren't in the draft.

When `saving` sets a column back to its old value, the update doesn't write it. When that leaves nothing to write, the update runs no query and dispatches no event. When `saving` sets the column that `increment` adds to, the update writes the value that `saving` set.

`updating` sees the old values in `Changes`, and can stop an update or change the model. `saving` sees only what's about to be written, and runs for inserts too.

An error from a hook stops the write, and the caller gets the error. When `updating` or `saving` fails, the model keeps its changes, as when the update query fails.

<a name="scopes"></a>
## Scopes

<a name="local-scopes"></a>
### Local scopes

A local scope is a function that returns a condition. `#[model]` adds a constant per column, so a scope can't take a column's name. Name a scope for a `published` column `is_published`, not `published`. Conditions combine with `&`, `|`, and `!`, and they work in `filter`, in `has_where`, and in relation queries:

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

<a name="global-scopes"></a>
### Global scopes

A global scope adds clauses to every query of a model. Implement `global_scope` in the model's `Hooks`:

```rust
impl Hooks for Document {
    fn global_scope(query: Builder<Self>) -> Builder<Self> {
        query.filter(Document::archived.eq(false))
    }
}
```

The scope applies to `Document::query()` and everything built on it: `all`, `find`, `first_where`, `destroy`, relation queries such as `team.documents()`, eager loads, relation filters such as `has`, and route model binding. A route key that the scope hides is a 404.

`without_global_scope()` removes the scope from one query, including a relation's query or an eager load's query:

```rust
let every_document = Document::query().without_global_scope().get().await?;
let teams = Team::query()
    .with(Team::documents.query(|documents| documents.without_global_scope()))
    .get()
    .await?;
```

A global scope may add filters, joins, and orderings. A query panics when the scope adds anything else, such as a limit, because `without_global_scope()` couldn't remove it. Writes to one model, `fresh`, and `refresh` find the row by its key and skip the scope.
