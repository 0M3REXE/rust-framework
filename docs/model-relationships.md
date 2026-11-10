# Database: model relationships

- [Introduction](#introduction)
- [Declaring relationships](#declaring-relationships)
    - [Belongs to](#belongs-to)
    - [Has one and has many](#has-one-and-has-many)
    - [Belongs to many](#belongs-to-many)
- [Querying related models](#querying-related-models)
- [Filtering by related rows](#filtering-by-related-rows)
- [Eager loading](#eager-loading)
    - [Nested eager loading](#nested-eager-loading)
    - [Constraining eager loads](#constraining-eager-loads)
    - [Counting related rows](#counting-related-rows)
    - [Loading into models you already have](#loading-into-models-you-already-have)
    - [Reading loaded relationships](#reading-loaded-relationships)
- [Creating and updating related models](#creating-related-models)
- [Attaching and syncing join rows](#attaching-and-syncing-join-rows)
- [Reading join-row columns](#reading-join-row-columns)
    - [Filtering and ordering by join-row columns](#filtering-by-join-row-columns)
    - [Writing join-row columns](#writing-join-row-columns)
- [Serializing relationships](#serializing-relationships)

<a name="introduction"></a>
## Introduction

Tables are often related to each other. A blog post belongs to the user who wrote it, and it has many comments. Relationships let you declare these connections on your [models](models.md) once, then load, filter, and create the related models without writing those queries yourself.

A relationship is a field of a model, marked with an attribute such as `#[has_many]`. This `Post` belongs to a user and has many comments:

```rust
// src/models/post.rs
use laravel::model::{BelongsTo, HasMany, model};
use laravel::time::Timestamp;

use crate::models::{Comment, User};

#[model]
#[derive(Clone, Debug, Serialize)]
pub struct Post {
    pub id: i64,
    pub user_id: i64,
    pub title: String,
    #[default]
    pub votes: i64,
    pub published_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,

    #[belongs_to]
    pub user: BelongsTo<User>,
    #[has_many]
    pub comments: HasMany<Comment>,
}
```

```rust
// src/models/comment.rs
use laravel::model::{BelongsTo, model};

use crate::models::User;

#[model]
#[derive(Clone, Debug, Serialize)]
pub struct Comment {
    pub id: i64,
    pub post_id: i64,
    pub user_id: i64,
    pub body: String,
    #[default]
    pub approved: bool,

    #[belongs_to]
    pub user: BelongsTo<User>,
}
```

Declaring `comments` gives you three ways to name it, and each one does a different job:

| You write | It is |
| --- | --- |
| `post.comments` | The comments that a query loaded. Reading them runs no query |
| `post.comments()` | A query of this post's comments |
| `Post::comments` | The relationship itself, which you pass to `with`, `has`, and `with_count` |

This handler uses all three. It loads the post with its user and comments, then counts the approved comments with a query of its own:

```rust
use laravel::inertia::{self, props};

use crate::models::{Comment, Post};

pub async fn show(Params(id): Params<i64>) -> laravel::Result<inertia::Response> {
    let post = Post::query().with((Post::user, Post::comments)).find_or_fail(id).await?;

    let author = post.user.name.clone();
    let approved = post.comments().filter(Comment::approved.eq(true)).count().await?;

    inertia::render("Posts/Show", props! { post, author, approved })
}
```

Reading a relationship field never runs a query. Every query has an `.await`, so you can always see where one runs.

<a name="declaring-relationships"></a>
## Declaring relationships

Mark a field with a relationship attribute, and give it the matching type:

| Attribute | Field type | Reads like |
| --- | --- | --- |
| `#[belongs_to]` | `BelongsTo<User>` or `BelongsTo<Option<User>>` | `User` or `Option<User>` |
| `#[has_one]` | `HasOne<Profile>` or `HasOne<Option<Profile>>` | `Profile` or `Option<Profile>` |
| `#[has_many]` | `HasMany<Post>` | `[Post]` |
| `#[belongs_to_many]` | `BelongsToMany<Tag>`, or `BelongsToMany<Role, Membership>` with [join-row columns](#reading-join-row-columns) | `[Tag]`, or `[Joined<Role, Membership>]` |

A relationship field isn't a column. A query returns each model with its relationships unloaded, until you ask for them with [eager loading](#eager-loading).

<a name="belongs-to"></a>
### Belongs to

A `#[belongs_to]` relationship reads a foreign key column of this model. By default, the foreign key is the field's name followed by `_id`, and it holds the related model's key, so `user` reads `user_id`:

```rust
use laravel::model::{BelongsTo, model};

use crate::models::User;

#[model]
#[derive(Clone)]
pub struct Post {
    pub id: i64,
    pub user_id: i64,
    pub editor_id: Option<i64>,

    #[belongs_to]
    pub user: BelongsTo<User>,
    #[belongs_to]
    pub editor: BelongsTo<Option<User>>,
}
```

Declare `BelongsTo<Option<User>>` for a nullable foreign key, as `editor` does, and whenever the related row may be missing. Loading a `BelongsTo<User>` fails when no user has the key.

When your columns don't follow the convention, name them. `foreign_key` is this model's column, and `owner_key` is the related model's column that it matches. This `author` reads the post's `author_email` column, which holds a user's `email` instead of their key:

```rust
#[belongs_to(foreign_key = "author_email", owner_key = "email")]
pub author: BelongsTo<User>,
```

<a name="has-one-and-has-many"></a>
### Has one and has many

A `#[has_many]` relationship is the other side of a `#[belongs_to]`. A user has many posts, and each post's `user_id` column holds the user's key. By default, the foreign key is this model's name in snake case followed by `_id`, such as `user_id` for `User` and `blog_post_id` for `BlogPost`. To give the skeleton's `User` its posts, add a field:

```rust
// src/models/user.rs
use laravel::auth::Authenticatable;
use laravel::model::{HasMany, model};

use crate::models::Post;

#[model]
#[derive(Clone, Debug, Serialize, Authenticatable)]
pub struct User {
    pub id: i64,
    pub name: String,
    pub email: String,
    // The skeleton's other fields...

    #[has_many]
    pub posts: HasMany<Post>,
}
```

A `#[has_one]` relationship works the same way, for a model with at most one row per user, such as a `Profile` with a `user_id` column. Loading a `HasOne<Profile>` fails when the user has no profile, so declare `HasOne<Option<Profile>>` when a profile may be missing:

```rust
#[has_one]
pub profile: HasOne<Option<Profile>>,
```

When the related model's column has another name, or holds something other than this model's key, name them with `foreign_key` and `local_key`. These are the posts whose `author_email` column holds the user's `email`:

```rust
#[has_many(foreign_key = "author_email", local_key = "email")]
pub authored_posts: HasMany<Post>,
```

<a name="belongs-to-many"></a>
### Belongs to many

Some relationships go both ways. A post has many tags, and each tag is on many posts. A `#[belongs_to_many]` relationship links two models like these through a join table, where each row holds one key of each model:

```rust
// src/models/post.rs
use laravel::model::{BelongsToMany, model};

use crate::models::Tag;

#[model]
#[derive(Clone, Debug, Serialize)]
pub struct Post {
    pub id: i64,
    // ...

    #[belongs_to_many]
    pub tags: BelongsToMany<Tag>,
}
```

```rust
// src/models/tag.rs
use laravel::model::model;

#[model]
#[derive(Clone, Debug, Serialize)]
pub struct Tag {
    pub id: i64,
    pub name: String,
}
```

The relationship expects these names for the join table and its columns:

| Option | Default | For `Post` and `Tag` |
| --- | --- | --- |
| `table` | Both models' names in snake case, in alphabetical order, joined by `_` | `post_tag` |
| `parent_column` | This model's name in snake case, followed by `_id` | `post_id` |
| `related_column` | The related model's name in snake case, followed by `_id` | `tag_id` |

Create the join table in a [migration](migrations.md). Give its two key columns a unique index, so a post can't get the same tag twice:

```rust
// database/migrations/2026_11_07_120000_create_post_tag_table.rs
use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("post_tag", |table| {
            table.foreign_id("post_id").constrained().cascade_on_delete();
            table.foreign_id("tag_id").constrained().cascade_on_delete();

            table.unique(["post_id", "tag_id"]);
        })
        .await
}
```

To use other names, pass the options:

```rust
#[belongs_to_many(table = "role_user", parent_column = "member_id", related_column = "role_id")]
pub roles: BelongsToMany<Role>,
```

<a name="querying-related-models"></a>
## Querying related models

The relationship method returns a query of the related rows. `user.posts()` is a `db::Builder<Post>` that already keeps only this user's posts, so every [query builder](queries.md) clause works on it. This handler lists the signed-in user's drafts, newest first:

```rust
use laravel::auth::Authenticated;

use crate::models::{Post, User};

pub async fn drafts(Authenticated(user): Authenticated<User>) -> laravel::Result<Json<Vec<Post>>> {
    let drafts = user.posts().filter(Post::published_at.is_null()).order_by(Post::created_at.desc()).get().await?;

    Ok(Json(drafts))
}
```

Counting and deleting work the same way:

```rust
let count = user.posts().count().await?;

user.posts().filter(Post::votes.lt(-10)).delete().await?;
```

A condition you add with `|` still matches only this user's posts, so `user.posts().filter(Post::votes.gt(100) | Post::title.eq("Hello"))` never returns another user's post.

For a `#[belongs_to_many]` relationship, the method returns a `model::ManyToMany`, which also [writes join rows](#attaching-and-syncing-join-rows). `post.tags().get()` and `post.tags().count()` work on it directly. To add clauses, call `query()` first:

```rust
let post = Post::find_or_fail(1).await?;

let tags = post.tags().query().order_by(Tag::name).get().await?;
```

<a name="filtering-by-related-rows"></a>
## Filtering by related rows

You may want only the models that have related rows, such as the users who have written a post. Pass the relationship to `has`:

```rust
use crate::models::{Post, User};

let authors = User::query().has(User::posts).get().await?;
let popular = User::query().has_where(User::posts, Post::votes.gt(10)).get().await?;
let lurkers = User::query().doesnt_have(User::posts).get().await?;
```

| Method | Keeps the models that have |
| --- | --- |
| `has(User::posts)` | At least one post |
| `has_where(User::posts, condition)` | At least one post that meets `condition` |
| `doesnt_have(User::posts)` | No posts |

`User::posts.exists()` is the condition that `has` adds. It's a `db::Condition`, so you may combine it with `|`, `&`, and `!`, or nest it in `has_where`. These find the users who have a post or a `@laravel.com` address, and the users who have a post with comments:

```rust
let users = User::query().filter(User::posts.exists() | User::email.ends_with("@laravel.com")).get().await?;
let commented = User::query().has_where(User::posts, Post::comments.exists()).get().await?;
```

<a name="eager-loading"></a>
## Eager loading

Say you list 25 posts with each author's name. If you queried each post's author in the loop, you'd run 26 queries: one for the posts and one for each author. Eager loading needs two. `with` loads a relationship into every model a query returns:

```rust
use crate::models::Post;

let posts = Post::query().with(Post::user).get().await?;

for post in &posts {
    println!("{} by {}", post.title, post.user.name);
}
```

The query of posts runs first. Then one query loads the users of all those posts, and puts each user in its post's `user` field. To load several relationships, pass them as a tuple, such as `.with((Post::user, Post::comments))`. Each relationship runs its own query.

<a name="nested-eager-loading"></a>
### Nested eager loading

To load the relationships of the related models, call `with` on the relationship. This loads each user's posts, and each post's comments and tags:

```rust
use crate::models::{Post, User};

let users = User::query()
    .with(User::posts.with((Post::comments, Post::tags)))
    .get()
    .await?;
```

<a name="constraining-eager-loads"></a>
### Constraining eager loads

To load only some related models, pass a closure to the relationship's `query`. The closure adds clauses to the query that loads them. This loads each user's three newest published posts:

```rust
use crate::models::{Post, User};

let users = User::query()
    .with(User::posts.query(|posts| {
        posts.filter(!Post::published_at.is_null()).order_by(Post::published_at.desc()).limit(3)
    }))
    .get()
    .await?;
```

A `limit` or `offset` applies to each user's posts, not to all the posts together, so every user gets their own three. Give a limited load an `order_by`, so you choose which posts each user gets.

`with` and `query` chain in either order, so `User::posts.with(Post::comments).query(|posts| posts.limit(3))` loads the comments of each user's three posts.

<a name="counting-related-rows"></a>
### Counting related rows

To show how many comments each post has without loading them, use `with_count`, then read the number with the relationship field's `count()`:

```rust
use crate::models::Post;

let posts = Post::query().with_count(Post::comments).get().await?;

for post in &posts {
    println!("{} has {} comments", post.title, post.comments.count());
}
```

To count only some rows, pass a constrained relationship. This counts each post's approved comments:

```rust
use crate::models::{Comment, Post};

let posts = Post::query()
    .with_count(Post::comments.query(|comments| comments.filter(Comment::approved.eq(true))))
    .get()
    .await?;
```

<a name="loading-into-models-you-already-have"></a>
### Loading into models you already have

When you already have a model, such as one from [route model binding](models.md#route-model-binding), `load` loads its relationships. It also works on a `Vec` or slice of models, and takes what `with` takes, including a tuple:

```rust
use laravel::inertia::{self, props};

use crate::models::{Post, User};

pub async fn show(mut user: User) -> laravel::Result<inertia::Response> {
    user.load(User::posts.with(Post::comments)).await?;

    inertia::render("Users/Show", props! { user })
}
```

```rust
let mut users = User::all().await?;

users.load((User::posts, User::profile)).await?;
```

`load` runs its query every time, and replaces what a model already holds. When some of your models may already hold a relationship, use `load_missing` instead. Say a helper renders posts with their authors, and some of its callers loaded the authors with `with`. `load_missing` loads the authors only into the posts that don't hold them yet, and runs no query when every post holds its author:

```rust
use laravel::inertia::{self, props};

use crate::models::Post;

pub async fn render_feed(mut posts: Vec<Post>) -> laravel::Result<inertia::Response> {
    posts.load_missing(Post::user).await?;

    inertia::render("Posts/Feed", props! { posts })
}
```

A nested relationship loads the same way at each level. This loads the posts of the users that don't hold them yet, then the comments of every post that doesn't hold them yet, including the posts the users already held:

```rust
users.load_missing(User::posts.with(Post::comments)).await?;
```

A model that holds only a relationship's count from [`with_count`](#counting-related-rows) doesn't hold the relationship, so `load_missing` loads it. A constrained relationship's clauses apply only to the models that `load_missing` loads into. A model that already holds the relationship keeps it as it is, even when another query loaded it. To replace it, use `load`.

<a name="reading-loaded-relationships"></a>
### Reading loaded relationships

A loaded relationship field reads like its value. A `BelongsTo<User>` reads like a `User`, and a `HasMany<Comment>` like a slice of comments:

```rust
let post = Post::query().with((Post::user, Post::comments)).find_or_fail(1).await?;

let author = &post.user.name;
let count = post.comments.len();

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

<a name="creating-related-models"></a>
## Creating and updating related models

To add a comment to a post, pass the post's `comments()` query to `create!`, followed by the comment's fields. The create sets the comment's `post_id` to the post's key:

```rust
use laravel::auth::Authenticated;
use laravel::model::create;

use crate::models::{Post, User};

pub async fn store(post: Post, Authenticated(user): Authenticated<User>) -> laravel::Result<Redirect> {
    create!(post.comments() { body: "First!", user: &user }).await?;

    Ok(Redirect::back())
}
```

Creating through a relationship also works with a [fill struct](models.md#fill-structs), as in `create!(post.comments() { ..input })`, and with a list:

```rust
let comments = create!([
    post.comments() { body: "One", user: &user },
    post.comments() { body: "Two", user: &user },
])
.await?;
```

Through a `#[belongs_to_many]` relationship, the create inserts the tag and the join row that links it to the post:

```rust
let tag = create!(post.tags() { name: "Rust" }).await?;
```

To build the create in steps, `post.comments().create()` returns the comment's create builder with the foreign key set. `create_many` takes a list of creates or fill structs, and inserts them in one transaction:

```rust
let comment = post.comments().create().body("Nice post!").user(&user).await?;
let tags = post.tags().create_many([Tag::create().name("Rust"), Tag::create().name("Laravel")]).await?;
```

To create a model with its related models in one call, such as a user with their first post, see [creating related models together](models.md#creating-related-models-together).

To change which model a `#[belongs_to]` relationship refers to, such as to move a post to another author, update the relationship's field with the model:

```rust
use laravel::model::update;

update!(post { user: &user }).await?;
```

The update sets `user_id` to the user's key, and puts the user in `post.user`, so you can read `post.user` without loading it.

<a name="attaching-and-syncing-join-rows"></a>
## Attaching and syncing join rows

A `#[belongs_to_many]` method also writes the join table. When a user saves a post with the tags they picked, `sync` links exactly those tags:

```rust
use laravel::validation::Valid;

use crate::models::Post;

#[laravel::form]
#[validate(anyone)]
pub struct PostTags {
    pub tag_ids: Vec<i64>,
}

pub async fn update(post: Post, Valid(input): Valid<PostTags>) -> laravel::Result<Redirect> {
    post.tags().sync(&input.tag_ids).await?;

    Ok(Redirect::back())
}
```

| Method | What it does |
| --- | --- |
| `attach(tags)` | Inserts a join row for each tag |
| `detach(tags)` | Deletes the join rows of the tags, and returns how many it deleted |
| `sync(tags)` | Links exactly `tags`. It attaches the tags that aren't linked, and detaches the linked tags that aren't in `tags` |
| `toggle(tags)` | Detaches the linked tags of `tags`, and attaches the others |
| `update_join_row(tag, values)` | Sets `values` on the join row of `tag`, such as a `pinned` column of `post_tag` |

Each method takes a model or its key, by value or by reference, alone or in an array, `Vec`, or slice:

```rust
use laravel::db;
use laravel::model::create;

use crate::models::Tag;

let rust = create!(Tag { name: "Rust" }).await?;
let release = create!(Tag { name: "Release notes" }).await?;

post.tags().attach([&rust, &release]).await?;
post.tags().attach([1, 2]).await?;
post.tags().detach(&release).await?;
post.tags().update_join_row(&rust, db::values! { pinned: true }).await?;
```

To set columns of the join rows as you link them, pass a pair of the models and their values. `attach` and `toggle` set the values on the rows they insert, and `sync` sets them on every row it keeps, too:

```rust
post.tags().attach((&rust, db::values! { pinned: true })).await?;
post.tags().sync([(&release, db::values! { pinned: true }), (&rust, db::values! { pinned: false })]).await?;
```

The database checks these values only when the query runs, so a misspelled column fails at run time. To have the compiler check each column's name and type, and to read the columns back with the tags, describe them in a [join row](#reading-join-row-columns).

`sync` and `toggle` return a `model::SyncChanges`, with the keys they `attached` and `detached`, and the keys whose values `sync` `updated`:

```rust
let changes = post.tags().sync([2, 3]).await?;

if !changes.attached.is_empty() {
    // Tell the followers of the new tags...
}
```

<a name="reading-join-row-columns"></a>
## Reading join-row columns

A join table often holds more than the two keys. A user's role may expire, so `role_user` has an `expires_at` column next to `user_id` and `role_id`, and the admin page shows each role with its expiry. To read these columns with the related models, describe them in a struct that derives `JoinRow`, with a field per column:

```rust
// src/models/membership.rs
use laravel::model::JoinRow;
use laravel::time::Timestamp;

/// A row of `role_user`: a user's role, and when it expires.
#[derive(Clone, Debug, Serialize, JoinRow)]
#[join_row(table = "role_user")]
pub struct Membership {
    pub level: String,
    pub expires_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
```

The struct lists only the columns you use. By default, its table is the struct's name in snake case, so a `RoleUser` struct reads `role_user`. A struct with a name of its own, such as `Membership`, names its table with `#[join_row(table = "..")]`. A field's type is its cast, as on a model, and `#[column("..")]` and `#[default]` work as they do on a model's fields. As with a model's timestamps, a `created_at` field gets the current time when a write inserts the join row, and an `updated_at` field gets it whenever a write inserts or changes the row.

Then name the struct as the relationship field's second type parameter, on both sides of the relationship:

```rust
// src/models/user.rs
use laravel::model::{BelongsToMany, model};

use crate::models::{Membership, Role};

#[model]
#[derive(Clone, Debug, Serialize)]
pub struct User {
    pub id: i64,
    // ...

    #[belongs_to_many]
    pub roles: BelongsToMany<Role, Membership>,
}
```

```rust
// src/models/role.rs
#[model]
#[derive(Clone, Debug, Serialize)]
pub struct Role {
    pub id: i64,
    pub name: String,

    #[belongs_to_many]
    pub users: BelongsToMany<User, Membership>,
}
```

The relationship takes its table from the join row, so `#[belongs_to_many]` doesn't take `table` here. `parent_column` and `related_column` still work.

Eager loading reads the join row of each related model. Each item of `user.roles` is a `model::Joined<Role, Membership>`, which reads like a `Role` and holds its row in `join`:

```rust
pub async fn show(mut user: User) -> laravel::Result<Response> {
    user.load(User::roles).await?;

    let admin_until = user
        .roles
        .iter()
        .find(|role| role.name == "admin")
        .and_then(|role| role.join.expires_at);

    inertia::render("Users/Show", props! { user, admin_until })
}
```

A role's methods work through it, and a `&Joined<Role, Membership>` passes where a function takes a `&Role`. The list holds `Joined` items, though, so a function that takes `&[Role]` doesn't take `&user.roles`. Have the function take an iterator of roles instead, and pass it `user.roles.iter().map(|role| &role.model)`.

The writes of `user.roles()` take a loaded role as they take a `Role`, so `user.roles().detach(&user.roles[0])` unlinks that role. Without a unique index on `role_user`, a user may be linked to one role twice. The role then appears twice, each time with its own row, and `detach` and `update_join_row` change both rows, because they find rows by the role's key.

To query one user's roles with their join rows without loading them into the user, such as to show them a page at a time, call `joined` on the relationship. Add clauses with `query`, then call `get`, `first`, `paginate`, `simple_paginate`, or `cursor`:

```rust
let roles = user
    .roles()
    .joined()
    .query(|roles| roles.order_by(Membership::created_at.desc()))
    .paginate(15)
    .await?;
```

`find` and `find_or_fail` read one related model with its row, by the model's key. `find` returns `None` when the user isn't linked to the role:

```rust
let expires_at = user
    .roles()
    .joined()
    .find(2)
    .await?
    .and_then(|role| role.join.expires_at);
```

`user.roles().get()` still returns plain roles.

<a name="filtering-by-join-row-columns"></a>
### Filtering and ordering by join-row columns

`JoinRow` gives the struct a typed column per field, such as `Membership::expires_at`. It works in every query that already joins the join table: the relationship's own query, the clauses of an eager load, `has_where`, and `with_count`. A scope on the join row names a filter you use often, and a method on the join row checks one row you've loaded:

```rust
use laravel::db::Condition;

impl Membership {
    /// Memberships that haven't expired.
    pub fn current() -> Condition {
        Membership::expires_at.is_null() | Membership::expires_at.gt(laravel::now())
    }

    /// Whether this membership hasn't expired.
    pub fn is_current(&self) -> bool {
        self.expires_at
            .is_none_or(|expires_at| expires_at > laravel::now().timestamp())
    }
}

let user = User::query()
    .with(User::roles.query(|roles| roles.filter(Membership::current()).order_by(Membership::created_at.desc())))
    .find_or_fail(1)
    .await?;

let admins = User::query().has_where(User::roles, Role::name.eq("admin") & Membership::current()).get().await?;
```

After `user.load(User::roles)`, as in the `show` handler above, `is_current` picks out the expired roles:

```rust
let expired: Vec<&str> = user
    .roles
    .iter()
    .filter(|role| !role.join.is_current())
    .map(|role| role.name.as_str())
    .collect();
```

To check one user's role without loading their roles, such as in a policy, filter the relationship's query:

```rust
let is_admin = user
    .roles()
    .query()
    .filter(Role::name.eq("admin") & Membership::current())
    .exists()
    .await?;
```

`latest`, `oldest`, `pluck`, and `value` take join-row columns too:

```rust
let newest: Vec<String> = user
    .roles()
    .query()
    .latest(Membership::created_at)
    .pluck(Role::name)
    .await?;
```

A query that doesn't join the table, such as `Role::query().filter(Membership::current())`, compiles but fails in the database, because the table isn't in the query.

<a name="writing-join-row-columns"></a>
### Writing join-row columns

To set a join row's columns in `attach`, `sync`, `toggle`, and `update_join_row`, pair the related model with `joined!`, followed by the join row's name and its columns. The compiler checks each column's name and the type of its value, and a relationship takes only the values of its own join row. As in a struct literal, a variable with the column's name may stand alone, as `level` does here:

```rust
use laravel::model::joined;
use laravel::validation::Valid;

#[laravel::form]
#[validate(anyone)]
pub struct GrantRole {
    pub level: String,
}

pub async fn grant(user: User, role: Role, Valid(GrantRole { level }): Valid<GrantRole>) -> laravel::Result<Redirect> {
    user.roles()
        .attach((&role, joined!(Membership { level, expires_at: laravel::now().plus(30.days()) })))
        .await?;

    Ok(Redirect::back())
}
```

`sync` takes a list of pairs, one per role, and `update_join_row` takes the role and its values:

```rust
user.roles()
    .sync([
        (1, joined!(Membership { level: "owner", expires_at: None })),
        (2, joined!(Membership { level: "member", expires_at: laravel::now().plus(7.days()) })),
    ])
    .await?;

user.roles().update_join_row(&role, joined!(Membership { expires_at: None })).await?;
```

An edit form that sends only the fields that changed, such as a `PATCH` request, needs a [fill struct](models.md#fill-structs) for the join row, with [`Sometimes`](models.md#updating-only-the-fields-a-request-sends) fields. Put `..input` at the end of `joined!`. A field the request leaves out keeps its column, and when the request leaves out every field, `update_join_row` runs no query and leaves `updated_at` alone:

```rust
use laravel::validation::{Sometimes, Valid};

#[laravel::form(fills = Membership)]
#[validate(anyone)]
pub struct EditMembership {
    pub level: Sometimes<String>,
    pub expires_at: Sometimes<Option<Timestamp>>,
}

pub async fn update(user: User, role: Role, Valid(input): Valid<EditMembership>) -> laravel::Result<Redirect> {
    user.roles().update_join_row(&role, joined!(Membership { ..input })).await?;

    Ok(Redirect::back())
}
```

When your code decides which columns to set, build the values in steps. `Membership::values()` returns a builder with a setter for each column, and `.fill(input)` is the builder's `..input`. The writes take the builder as they take `joined!`:

```rust
let mut values = Membership::values().fill(input);

if role.name == "admin" {
    values = values.expires_at(laravel::now().plus(30.days()));
}

user.roles().update_join_row(&role, values).await?;
```

A write that inserts join rows, such as `attach`, `sync`, `toggle`, or a [factory's `has`](factories.md#belongs-to-many), fails before its query when a row would lack a column that isn't an `Option`, `#[default]`, a timestamp, or `id`, such as `level` above. The error names the column.

A create through the relationship, such as `create!(user.roles() { name: "Billing" })`, can't give the join row values, so it fails the same way when the join row has a required column. Create the role, then attach it, in a [transaction](database.md#transactions), so a failed attach doesn't leave the role behind:

```rust
use laravel::db;
use laravel::model::create;

let role = db::transaction(async |_| {
    let role = create!(Role { name: "Billing" }).await?;
    user.roles().attach((&role, joined!(Membership { level: "owner" }))).await?;

    Ok(role)
})
.await?;
```

<a name="serializing-relationships"></a>
## Serializing relationships

When a model derives `Serialize`, a loaded relationship serializes under its field's name, and a `with_count` count under the field's name with `_count` added. An unloaded relationship is left out, so a page gets only what you loaded:

```rust
let user = User::query()
    .with(User::posts)
    .with_count(User::posts)
    .find_or_fail(1)
    .await?;

// {"id":1,"name":"Taylor","posts":[{"id":1,"user_id":1,"title":"Hello"}],"posts_count":1}
let json = serde_json::to_string(&user)?;
```

To serialize a model without the relationships it has loaded, call `without_relations`. It returns a copy with the same columns, and no relationships loaded or counted:

```rust
// {"id":1,"name":"Taylor"}
let json = serde_json::to_string(&user.without_relations())?;
```

A related model with a [join row](#reading-join-row-columns) serializes as its fields with the row under `join`:

```json
{"id":1,"name":"Taylor","roles":[{"id":2,"name":"admin","join":{"level":"owner","expires_at":null,"created_at":"2026-11-10T09:00:00Z","updated_at":"2026-11-10T09:00:00Z"}}]}
```

A `#[serde(rename_all = "camelCase")]` on the model renames both keys as it renames the columns, so a `blog_posts` relationship serializes as `blogPosts` and `blogPostsCount`.
