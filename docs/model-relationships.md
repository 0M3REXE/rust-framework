# Database: model relationships

- [Introduction](#introduction)
- [Declaring relationships](#declaring-relationships)
    - [Belongs to](#belongs-to)
    - [Has one and has many](#has-one-and-has-many)
    - [Belongs to many](#belongs-to-many)
- [Eager loading](#eager-loading)
    - [Nested eager loading](#nested-eager-loading)
    - [Constraining eager loads](#constraining-eager-loads)
    - [Counting related rows](#counting-related-rows)
    - [Loading into models you already have](#loading-into-models-you-already-have)
- [Reading loaded relationships](#reading-loaded-relationships)
- [Querying related models](#querying-related-models)
- [Filtering by related rows](#filtering-by-related-rows)
- [Creating related models](#creating-related-models)
- [Attaching and syncing join rows](#attaching-and-syncing-join-rows)
- [Serializing relationships](#serializing-relationships)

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

A relationship field isn't a column. A model that a query returns starts with every relationship unloaded, and `update` never writes one. A relationship field's default is also unloaded, so `#[derive(Default)]` and struct literals still work.

`#[model]` adds a method named after each relationship field, such as `post.comments()`. A relationship field can't have the name of another method that `#[model]` adds, such as `load`.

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

A `#[belongs_to_many]` relationship links two models through a join table. Each join row holds one key of each model:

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
| `parent_column` | This model's name in snake case, followed by `_id` | `post_id` |
| `related_column` | The related model's name in snake case, followed by `_id` | `tag_id` |

```rust
#[belongs_to_many(table = "role_user", parent_column = "member_id", related_column = "role_id")]
pub roles: BelongsToMany<Role>,
```

<a name="eager-loading"></a>
## Eager loading

`with` loads a relationship into every model a query returns:

```rust
let users = User::query().with(User::posts).get().await?;
```

The query of users runs first. Then one query loads the posts of all of those users, and puts each post into its user's `posts` field. Two queries load the posts of 25 users, not 26.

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

A `limit` or `offset` applies to each user's posts, so every user gets their own 3 newest posts. Without an `order_by`, each user gets their posts with the lowest keys.

`with` and `query` chain in either order, so `User::posts.with(Post::comments).query(|posts| posts.limit(3))` loads the comments of each user's 3 posts.

When `with` or `load` names one relationship more than once, one query loads it. That query loads the nested relationships of every mention, and uses the `query` clauses of the last mention that has them.

<a name="counting-related-rows"></a>
### Counting related rows

`with_count` counts the related rows of a relationship without loading them. The relationship field's `count()` returns the number:

```rust
let users = User::query().with_count(User::posts).get().await?;

for user in &users {
    println!("{} has {} posts", user.name, user.posts.count());
}
```

`with_count(User::posts.query(..))` counts only the rows that its clauses keep. On a `BelongsTo` or `HasOne` relationship, the count is 0 or 1.

<a name="loading-into-models-you-already-have"></a>
### Loading into models you already have

`load` loads a relationship into a model you already have, or into a `Vec` or slice of models. The `LoadRelations` trait, which `laravel::prelude::*` imports, adds `load` to lists:

```rust
use laravel::model::LoadRelations;

user.load(User::posts).await?;

let mut users = User::all().await?;
users.load(User::posts.with(Post::comments)).await?;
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
| `count()` | The number from [`with_count`](#counting-related-rows). On `HasMany` and `BelongsToMany`, without `with_count`, the number of loaded models |

<a name="querying-related-models"></a>
## Querying related models

The relationship method returns a query of the related rows, such as `db::Builder<Post>` for `user.posts()`. The query already keeps only this user's posts, and every [query builder](queries.md) clause works on it:

```rust
let drafts = user.posts().filter(Post::published_at.is_null()).count().await?;
let popular = user.posts().filter(Post::votes.gt(100)).order_by(Post::votes.desc()).get().await?;
user.posts().filter(Post::spam.eq(true)).delete().await?;
```

Each `filter` adds a condition that must also hold. A condition with `|` still matches only this user's posts:

```rust
user.posts().filter(Post::votes.gt(100) | Post::title.eq("Hello"));
```

For a `#[belongs_to_many]` relationship, the method returns a `model::ManyToMany`, which also [writes join rows](#attaching-and-syncing-join-rows). It derefs to the query, so `post.tags().get()` and `post.tags().count()` work. To add clauses, call `query()`:

```rust
let tags = post.tags().query().order_by(Tag::name).get().await?;
```

<a name="filtering-by-related-rows"></a>
## Filtering by related rows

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

`User::posts.exists()` returns the condition as a `db::Condition`, to combine with `|`, `&`, and `!`:

```rust
let users = User::query().filter(User::posts.exists() | User::admin.eq(true)).get().await?;
```

<a name="creating-related-models"></a>
## Creating related models

`create!` through a relationship query creates a related model and sets the foreign key. Write the query, then the fields:

```rust
use laravel::model::create;

let comment = create!(post.comments() { body: "First", user: &user }).await?;
assert_eq!(comment.post_id, post.id);

let comment = create!(post.comments() { ..input }).await?;
let comments = create!([post.comments() { body: "One" }, post.comments() { body: "Two" }]).await?;
```

Through a `#[belongs_to_many]` relationship, the create inserts the row and its join row in one transaction:

```rust
let tag = create!(post.tags() { name: "Rust" }).await?;
```

On the builder, `post.comments().create()` returns the related model's create builder with the foreign key set. `create_many` takes a list of creates or [fill structs](models.md#fill-structs), and inserts them in one transaction:

```rust
let comment = post.comments().create().body(&input.body).user(&user).await?;
let tags = post.tags().create_many([Tag::create().name("Rust"), Tag::create().name("PHP")]).await?;
```

The relationship's foreign key replaces a value that the create sets for the same column.

To create a model with its related models in one call, see [creating related models together](models.md#creating-related-models-together).

To change which model a `#[belongs_to]` relationship refers to, update the relationship's field with the model:

```rust
use laravel::model::update;

update!(post { user: &user }).await?;
```

The update sets `user_id` to the user's key, and puts the user in `post.user`, so you can read `post.user` without loading it.

<a name="attaching-and-syncing-join-rows"></a>
## Attaching and syncing join rows

The `model::ManyToMany` that a `#[belongs_to_many]` method returns writes the join table:

| Method | What it does |
| --- | --- |
| `attach(tags)` | Inserts a join row for each tag |
| `detach(tags)` | Deletes the join rows of the tags, and returns how many it deleted |
| `sync(tags)` | Links exactly `tags`. It attaches the tags that aren't linked and detaches the linked tags that aren't in `tags` |
| `toggle(tags)` | Detaches the linked tags of `tags`, and attaches the others |
| `update_join_row(tag, values)` | Sets `values` on the join row of `tag` |

Each method takes a model or a key, by value or by reference, or an array, `Vec`, or slice of them:

```rust
post.tags().attach([&php, &rust]).await?;
post.tags().attach([1, 2]).await?;
post.tags().detach(&php).await?;
post.tags().detach(rust.id).await?;
post.tags().sync(&tags).await?;
post.tags().update_join_row(&php, db::values! { pinned: true }).await?;
```

A model of another type, such as a `Post` passed to `post.tags().attach(..)`, fails to compile. To pass an iterator, collect it into a `Vec` first.

`sync` and `toggle` return a `model::SyncChanges` with the keys they `attached` and `detached`:

```rust
let changes = post.tags().sync([2, 3]).await?;
assert_eq!(changes.attached, [3]);
```

Two requests that sync one post at the same time can both attach the same key. To reject the duplicate row, add a unique index on the join table's two key columns.

<a name="serializing-relationships"></a>
## Serializing relationships

When a model derives `Serialize`, a loaded relationship serializes under its field's name, and a `with_count` count under the field's name with `_count` added. An unloaded relationship is left out:

```rust
let user = User::query()
    .with(User::posts)
    .with_count(User::posts)
    .find_or_fail(1)
    .await?;

// {"id":1,"name":"Taylor","posts":[{"id":1,"user_id":1,"title":"Hello"}],"posts_count":1}
serde_json::to_string(&user)?;
```

When a model derives `Deserialize`, it reads both keys back, so the restored model has the same relationships loaded and counted.

A `#[serde(rename_all = "..")]` on the model renames both keys as it renames the columns. With `camelCase`, a `blog_posts` relationship serializes as `blogPosts` and `blogPostsCount`.
