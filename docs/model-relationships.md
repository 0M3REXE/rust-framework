# Database: model relationships

- [Introduction](#introduction)
- [Declaring relationships](#declaring-relationships)
    - [Belongs to](#belongs-to)
    - [Has one and has many](#has-one-and-has-many)
    - [Belongs to many](#belongs-to-many)
- [Reading loaded relationships](#reading-loaded-relationships)
- [Eager loading](#eager-loading)
    - [Nested eager loading](#nested-eager-loading)
    - [Constraining eager loads](#constraining-eager-loads)
    - [Counting related rows](#counting-related-rows)
    - [Loading into models you have](#loading-into-models-you-have)
- [Querying relationships](#querying-relationships)
- [Filtering by relationships](#filtering-by-relationships)
- [Creating related models](#creating-related-models)
- [Pivot rows](#pivot-rows)
- [Serialization](#serialization)

<a name="introduction"></a>
## Introduction

A relationship is a field of a [model](models.md) that holds related models. Each relationship has three names:

| You write | It is |
| --- | --- |
| `post.comments` | The comments a query loaded. Reading them runs no query |
| `post.comments()` | A query of this post's comments |
| `Post::comments` | The relationship itself, which `with`, `has`, and `with_count` take |

```rust
use laravel::model::{BelongsTo, HasMany, model};

#[model]
#[derive(Clone, Debug, Serialize)]
pub struct Post {
    pub id: i64,
    pub user_id: i64,
    pub title: String,

    #[belongs_to]
    pub user: BelongsTo<User>,
    #[has_many]
    pub comments: HasMany<Comment>,
}

let post = Post::query().with(Post::user).with(Post::comments).find_or_fail(id).await?;
let author: &str = &post.user.name;
let approved = post.comments().filter(Comment::approved.eq(true)).count().await?;
```

A relationship field never runs a query. Every query has an `.await`, so you can see where each query runs.

`Post::comments.with(..)`, `.query(..)`, and `.exists()` are methods of the `laravel::model::Relation` trait. `laravel::prelude::*` imports it.

<a name="declaring-relationships"></a>
## Declaring relationships

Mark a field with a relationship attribute, and give it the matching type:

| Attribute | Field type | Derefs to |
| --- | --- | --- |
| `#[belongs_to]` | `BelongsTo<User>` or `BelongsTo<Option<User>>` | `User` or `Option<User>` |
| `#[has_one]` | `HasOne<Profile>` or `HasOne<Option<Profile>>` | `Profile` or `Option<Profile>` |
| `#[has_many]` | `HasMany<Post>` | `[Post]` |
| `#[belongs_to_many]` | `BelongsToMany<Tag>` | `[Tag]` |

A relationship field isn't a column. A model read from the database starts with every relationship field unloaded, and `update` never writes one. A relationship field also defaults to unloaded, so `#[derive(Default)]` and struct literals still work.

`#[model]` adds a method named after each relationship field, so a relationship field can't take the name of another generated method, such as `load`.

<a name="belongs-to"></a>
### Belongs to

A `#[belongs_to]` relationship reads a foreign key column of this model. By default, the foreign key is the field's name followed by `_id`, and it refers to the related model's key:

```rust
#[model]
#[derive(Clone)]
pub struct Post {
    pub id: i64,
    pub user_id: i64,
    pub editor_id: Option<i64>,
    pub author_uuid: Uuid,

    #[belongs_to]
    pub user: BelongsTo<User>,
    #[belongs_to]
    pub editor: BelongsTo<Option<User>>,
    #[belongs_to(foreign_key = "author_uuid", owner_key = "uuid")]
    pub author: BelongsTo<Author>,
}
```

The field type must match the foreign key. Declare `BelongsTo<User>` for a foreign key that isn't an `Option`, and `BelongsTo<Option<User>>` for one that is. A mismatch fails to compile with a message that names the type to declare.

Loading a `BelongsTo<User>` fails when no user has the key, because the field type says there is always one. When the related row can be missing, declare `BelongsTo<Option<User>>`.

<a name="has-one-and-has-many"></a>
### Has one and has many

A `#[has_one]` or `#[has_many]` relationship reads a foreign key column of the related model. By default, the foreign key is this model's name in snake case followed by `_id`, such as `user_id` for `User` and `blog_post_id` for `BlogPost`. It holds this model's key:

```rust
#[model]
#[derive(Clone)]
pub struct User {
    pub id: i64,
    pub email: String,

    #[has_many]
    pub posts: HasMany<Post>,
    #[has_one]
    pub profile: HasOne<Option<Profile>>,
    #[has_many(foreign_key = "owner_email", local_key = "email")]
    pub invoices: HasMany<Invoice>,
}
```

`local_key` names the field of this model that the foreign key holds, instead of the key. Loading a `HasOne<Profile>` fails when the user has no profile, so declare `HasOne<Option<Profile>>` when a profile can be missing.

<a name="belongs-to-many"></a>
### Belongs to many

A `#[belongs_to_many]` relationship links two models through a pivot table. Each pivot row holds one key of each model:

```rust
#[model]
#[derive(Clone)]
pub struct Post {
    pub id: i64,

    #[belongs_to_many]
    pub tags: BelongsToMany<Tag>,
}
```

| Option | Default | For `Post` and `Tag` |
| --- | --- | --- |
| `table` | Both models' names in snake case, in alphabetical order, joined by `_` | `post_tag` |
| `foreign_pivot_key` | This model's name in snake case, followed by `_id` | `post_id` |
| `related_pivot_key` | The related model's name in snake case, followed by `_id` | `tag_id` |

```rust
#[belongs_to_many(table = "role_user", foreign_pivot_key = "member_id", related_pivot_key = "role_id")]
pub roles: BelongsToMany<Role>,
```

<a name="reading-loaded-relationships"></a>
## Reading loaded relationships

A loaded relationship field derefs to its value, so you read it like the value:

```rust
let post = Post::query().with(Post::user).with(Post::comments).find_or_fail(1).await?;

post.user.name;
post.comments.len();
for comment in &post.comments {
    // ...
}
```

Reading a relationship that the query didn't load panics. The message names the call to add:

```text
Post::comments isn't loaded; add `.with(Post::comments)` to the query
```

When loading depends on a condition, use the methods that don't panic:

| Method | Returns |
| --- | --- |
| `is_loaded()` | Whether a query loaded the relationship |
| `try_loaded()` | `Some` of the loaded value, or `None` |
| `count()` | On `HasMany` and `BelongsToMany`, the number from [`with_count`](#counting-related-rows), or else the number of loaded models |

<a name="eager-loading"></a>
## Eager loading

`with` loads a relationship into every model a query returns:

```rust
let users = User::query().with(User::posts).get().await?;
```

The query of users runs first. Then one query loads the posts of all of those users, with `where "posts"."user_id" in (...)`, and the posts go into the matching users' `posts` fields. Two queries load the posts of 25 users, not 26. A key list longer than 1,000 keys runs as several queries, so no query exceeds a database's limit on bound parameters.

`with` adds the key columns it matches by. A `select` that leaves out `users.id` still loads the posts:

```rust
let users = User::query().select([User::name]).with(User::posts).get().await?;
```

`with` takes only relationships of the query's model. `User::query().with(Post::comments)` fails to compile.

<a name="nested-eager-loading"></a>
### Nested eager loading

To load the relationships of the related models, call `with` on the relationship:

```rust
let users = User::query()
    .with(User::posts.with(Post::comments).with(Post::tags))
    .get()
    .await?;
```

Each level runs one query. A nested relationship must belong to the related model, so `User::posts.with(User::posts)` fails to compile.

<a name="constraining-eager-loads"></a>
### Constraining eager loads

`query` takes a closure that adds clauses to the related query:

```rust
let users = User::query()
    .with(User::posts.query(|posts| posts.filter(!Post::published_at.is_null()).order_by(Post::published_at.desc()).limit(3)))
    .get()
    .await?;
```

A `limit` or `offset` applies to each user's posts, so every user gets their own 3 newest posts. The query numbers each user's rows with `row_number() over (partition by ..)`, which needs SQLite 3.25, PostgreSQL, MySQL 8.0, or MariaDB 10.2 or later. Without an `order_by`, the rows are numbered by key.

<a name="counting-related-rows"></a>
### Counting related rows

`with_count` counts the related rows of a `HasMany` or `BelongsToMany` relationship without loading them:

```rust
let users = User::query().with_count(User::posts).get().await?;

for user in &users {
    println!("{} has {} posts", user.name, user.posts.count());
}
```

The count runs as one grouped query, and `with_count(User::posts.query(..))` counts only the rows that its clauses keep. `with_count` on a `#[belongs_to]` or `#[has_one]` relationship fails to compile, because the relationship holds one model:

```text
error[E0277]: `with_count` counts a list of related models, and this relation holds one model
```

<a name="loading-into-models-you-have"></a>
### Loading into models you have

`load` loads a relationship into a model you already have, or into a `Vec` or slice of models. The `LoadRelations` trait, which `laravel::prelude::*` imports, adds `load` to lists:

```rust
use laravel::model::LoadRelations;

user.load(User::posts).await?;

let mut users = User::all().await?;
users.load(User::posts.with(Post::comments)).await?;
```

<a name="querying-relationships"></a>
## Querying relationships

For a `#[has_many]` relationship, the method returns a query of the related rows, such as `db::Builder<Post>` for `user.posts()`. It starts with the foreign key filter, so every [query builder](queries.md) clause works:

```rust
let drafts = user.posts().filter(Post::published_at.is_null()).count().await?;
let popular = user.posts().filter(Post::votes.gt(100)).order_by(Post::votes.desc()).get().await?;
user.posts().filter(Post::spam.eq(true)).delete().await?;
```

Each `filter` adds a condition that must also hold. A `|` inside `filter` stays inside the parentheses, so it can't match another user's posts:

```rust
// where "posts"."user_id" = ? and ("posts"."votes" > ? or "posts"."title" = ?)
user.posts().filter(Post::votes.gt(100) | Post::title.eq("Hello"));
```

For a `#[belongs_to_many]` relationship, the method returns a `model::Pivot`, which also writes [pivot rows](#pivot-rows). It derefs to the query, so `post.tags().get()` and `post.tags().count()` work. Call `query()` to add clauses:

```rust
let tags = post.tags().query().order_by(Tag::name).get().await?;
```

For a `#[belongs_to]` or `#[has_one]` relationship, the method returns a `model::One`. It also derefs to the query, so `post.user().first()` works. Call `query()` to add clauses:

```rust
let author = post.user().first().await?;
let active = post.user().query().filter(User::active.eq(true)).exists().await?;
```

<a name="filtering-by-relationships"></a>
## Filtering by relationships

These query methods keep the models that have, or don't have, related rows:

| Method | Keeps the models that have |
| --- | --- |
| `has(User::posts)` | At least one post |
| `has_where(User::posts, condition)` | At least one post that meets `condition` |
| `doesnt_have(User::posts)` | No posts |

```rust
let authors = User::query().has(User::posts).get().await?;
let popular = User::query().has_where(User::posts, Post::votes.gt(10)).get().await?;
let commented = User::query().has_where(User::posts, Post::comments.exists()).get().await?;
```

Each method compiles to a correlated `exists` subquery. When the subquery reads the outer query's table, as a relationship of a model to itself does, or as a related model's global scope that joins it does, it reads that table under another name, so the outer query's columns stay unambiguous.

`User::posts.exists()` returns the condition as a `db::Condition`, to combine with `|`, `&`, and `!`:

```rust
let users = User::query().filter(User::posts.exists() | User::admin.eq(true)).get().await?;
```

<a name="creating-related-models"></a>
## Creating related models

`create` and `create_many` on a relationship query insert [fill structs](models.md#fill-structs) and set the foreign key:

```rust
let comment = post.comments().create(NewComment { body: "First".into() }).await?;
assert_eq!(comment.post_id, post.id);

let comments = post.comments().create_many([first, second]).await?;
```

To change which model a `#[belongs_to]` relationship refers to, set the foreign key with `update`:

```rust
post.update(|post| post.user_id = user.id).await?;
```

<a name="pivot-rows"></a>
## Pivot rows

The `model::Pivot` that a `#[belongs_to_many]` method returns writes the pivot table:

| Method | What it does |
| --- | --- |
| `attach(keys)` | Inserts a pivot row for each key, in one statement |
| `detach(keys)` | Deletes the pivot rows of the keys, and returns how many it deleted |
| `sync(keys)` | Links exactly `keys`. It attaches the keys that aren't linked and detaches the linked keys that aren't in `keys` |
| `toggle(keys)` | Detaches the linked keys of `keys`, and attaches the others |
| `update_existing_pivot(key, values)` | Sets `values` on the pivot row of `key` |

```rust
post.tags().attach([1, 2]).await?;
post.tags().detach([1]).await?;

let changes = post.tags().sync([2, 3]).await?;
assert_eq!(changes.attached, [3]);
assert_eq!(changes.detached, Vec::<i64>::new());

post.tags().update_existing_pivot(2, db::values! { pinned: true }).await?;
```

`sync` and `toggle` return a `model::SyncChanges` with the keys they `attached` and `detached`. They read the linked keys, then write the changes, so two syncs of one post at the same time can both attach a key. Add a unique index on the pivot table's two columns to reject the second row.

<a name="serialization"></a>
## Serialization

When a model derives `Serialize`, `#[model]` leaves unloaded relationships out of the output. A loaded relationship serializes as its value:

```rust
let user = User::query().with(User::posts).find_or_fail(1).await?;

// {"id":1,"name":"Taylor","posts":[{"id":1,"user_id":1,"title":"Hello"}]}
serde_json::to_string(&user)?;
```

A `with_count` count doesn't serialize. To send it, select it into a response struct. When a model derives `Deserialize`, a missing relationship deserializes as unloaded.
