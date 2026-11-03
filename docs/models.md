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
    - [Finding or creating models](#finding-or-creating-models)
    - [Upserts](#upserts)
- [Updating models](#updating-models)
    - [Incrementing a column](#incrementing-a-column)
    - [Reloading from the database](#reloading-from-the-database)
- [Deleting models](#deleting-models)
- [Route model binding](#route-model-binding)
    - [Nested models](#nested-models)
- [Hooks](#hooks)
- [Events](#events)
    - [Muting events](#muting-events)
    - [Which writes run hooks and events](#which-writes-run-hooks-and-events)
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

Mark a field `#[default]` when the database has a default for its column. A [fill struct](#fill-structs) without that field leaves the column out of the insert, and the created model holds the database's value.

`#[model]` adds associated functions and methods to the struct, such as `query`, `find`, `create`, `update`, and `delete`. A field with the same name as one of them fails to compile. To keep a column named `query`, give the field another name and add `#[column("query")]`.

<a name="primary-keys"></a>
### Primary keys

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

When a model has `created_at` and `updated_at` fields, `create` sets both, and every update sets `updated_at`. The fields can be `Timestamp` or `Option<Timestamp>`. The times come from `laravel::now()`, so `app.travel(..)` in a test moves them.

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

To give a condition a name and reuse it, write a [local scope](#local-scopes).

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

`create` inserts the struct's fields and sets the [timestamps](#timestamps) and a generated [key](#primary-keys). It returns the row as the database stored it, with its key and its database defaults.

The fill struct lists the columns that a request can write. A column that the struct leaves out keeps its database default, so a request can't set `is_admin` unless a fill struct has that field. A field with no matching column fails to compile, and so does a field whose type can't fill its column.

Two field attributes change how a field fills:

- `#[fill(column = "nickname")]` fills a column with another name.
- `#[fill(skip)]` fills no column, for a form field such as `tag_ids` that you handle yourself.

To insert a value that doesn't come from the request, such as the signed-in user's key, call `set` before you await `create`. A value from `set` replaces the struct's value for the same column, and the [`saving` hook](#hooks) sees it:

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

<a name="hashing-passwords"></a>
### Hashing passwords

A `String` field that fills a `PasswordHash` column stores the password's hash, from `laravel::hash::make`. The plain password never reaches the database.

<a name="finding-or-creating-models"></a>
### Finding or creating models

These functions take a condition that finds an existing row and a fill struct for a new one:

| Function | What it does |
| --- | --- |
| `first_or_create(condition, input)` | Returns the first row that meets `condition`, or creates one from `input` |
| `create_or_first(condition, input)` | Creates a row from `input`. When the insert violates a unique index, it returns the first row that meets `condition` instead |
| `update_or_create(condition, input)` | Updates the first row that meets `condition` with `input`, or creates one from `input` |

`first_or_create` and `update_or_create` look for the row before they write. Two requests that run at the same time can both find no row and both insert. When a unique index covers the column, use `create_or_first`. It inserts first, so the second request finds the first request's row:

```rust
let user = User::create_or_first(User::email.eq(&input.email), input).await?;
```

<a name="upserts"></a>
### Upserts

`upsert` inserts several fill structs in one statement. A row that conflicts on the `unique_by` columns updates the `updates` columns instead. Pass columns of one type as an array, or columns of several types as a tuple:

```rust
User::upsert(rows, [User::email], (User::name, User::votes)).await?;
```

`upsert` sets the timestamps on new rows and `updated_at` on updated ones. The `unique_by` columns need a unique index, as in the [query builder's `upsert`](queries.md#upserts).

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

Both write only the columns that changed, plus `updated_at`. When nothing changed, they run no query.

To update many rows at once, use the query builder: `User::query().filter(..).update(values! { .. })`.

<a name="incrementing-a-column"></a>
### Incrementing a column

`increment` adds an amount in the database, as `votes = votes + 5`, so concurrent increments don't overwrite each other. It then adds the same amount to the model. To subtract, pass a negative amount:

```rust
user.increment(User::votes, 5).await?;
user.increment(User::votes, -1).await?;
```

<a name="reloading-from-the-database"></a>
### Reloading from the database

`fresh` reads the model's row again and returns it, or `None` when the row is gone. `refresh` replaces the model with its row, and fails with `ModelNotFound` when the row is gone:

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
| `saving` | The `Draft` of the columns about to be written | Before an insert, and before an update after `updating` |
| `updating` | The model with its changes, and the `Changes` with the old values | Before an update. Changes the hook makes to the model are written too |
| `deleting` | The model | Before the delete |

Use `saving` for a rule that applies to inserts and updates alike, such as the slug above. Use `updating` when the rule needs the old values.

`saving` receives a `Draft` instead of the model, because there's no model until the row is inserted. For `create`, the draft holds the fill struct's values. For an update, it holds only the columns that changed, so the hook above sets the slug only when the title changes. These `Draft` methods read and change it:

| Method | What it does |
| --- | --- |
| `get(Post::title)` | Returns the value the write gives the column, or `None` when the write leaves the column alone |
| `set(Post::slug, value)` | Writes the column. On an update, it also sets the model's field |
| `is_creating()` | Returns `true` for an insert |
| `model()` | On an update, returns the model with its changes, to read columns that the update doesn't write |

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

`model::without_events` runs a future without dispatching model events. A seeder uses it to insert rows without sending email. Hooks still run, so a slug that `saving` sets is still written:

```rust
use laravel::model;

model::without_events(async {
    User::create(admin).await?;
    Ok::<_, laravel::Error>(())
})
.await?;
```

To mute the events of one write, call its quiet form: `create_quietly`, `update_quietly`, `update_with_quietly`, `increment_quietly`, or `delete_quietly`. A relationship query also has `create_quietly`:

```rust
post.increment_quietly(Post::views, 1).await?;
```

<a name="which-writes-run-hooks-and-events"></a>
### Which writes run hooks and events

Hooks and events run for writes of one model. Query writes and `upsert` change rows without reading them as models, so they run neither:

| Write | Hooks | Event |
| --- | --- | --- |
| `create`, `create_many`, and `create` through a relationship, such as `user.posts().create(..)` | `saving` | `Created` |
| `first_or_create`, `create_or_first`, and `update_or_create` | `saving` when they insert, `updating` then `saving` when they update | `Created` when they insert, `Updated` when they change a row |
| `update`, `update_with`, and `increment` | `updating`, then `saving` | `Updated` |
| `delete` and `destroy` | `deleting` | `Deleted` for each model |
| `upsert`, and the query writes `insert`, `update`, and `delete` | None | None |

An `update` or `update_with` with no changes runs no query, no hook, and no event.

<a name="scopes"></a>
## Scopes

<a name="local-scopes"></a>
### Local scopes

A local scope is a function that returns a condition. Conditions combine with `&`, `|`, and `!`, and they work in `filter`, in `has_where`, and in relationship queries:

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

<a name="global-scopes"></a>
### Global scopes

A global scope adds clauses to every query of a model. Implement `global_scope` in the model's [`Hooks`](#hooks):

```rust
impl Hooks for Document {
    fn global_scope(query: Builder<Self>) -> Builder<Self> {
        query.filter(Document::archived.eq(false))
    }
}
```

The scope applies to `Document::query()` and everything built on it: `all`, `find`, `first_where`, `destroy`, relationship queries such as `team.documents()`, eager loads, relationship filters such as `has`, and route model binding. A route key that the scope hides is a 404. A global scope can add filters, joins, and orderings.

`without_global_scope()` removes the scope from one query, including a relationship's query or an eager load's query:

```rust
let every_document = Document::query().without_global_scope().get().await?;
let teams = Team::query()
    .with(Team::documents.query(|documents| documents.without_global_scope()))
    .get()
    .await?;
```
