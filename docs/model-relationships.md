# Database: Model Relationships

- [Introduction](#introduction)
- [Declaring relationships](#declaring-relationships)
    - [Belongs to](#belongs-to)
    - [Has one and has many](#has-one-and-has-many)
    - [Belongs to many](#belongs-to-many)
    - [Has one of many](#has-one-of-many)
    - [Filtered relationships](#filtered-relationships)
    - [Has one through and has many through](#has-many-through)
- [Querying related models](#querying-related-models)
- [Filtering by related rows](#filtering-by-related-rows)
    - [Filtering by the number of related rows](#filtering-by-the-number-of-related-rows)
- [Eager loading](#eager-loading)
    - [Nested eager loading](#nested-eager-loading)
    - [Constraining eager loads](#constraining-eager-loads)
    - [Counting related rows](#counting-related-rows)
    - [Sums, extremes, averages, and existence](#other-aggregate-functions)
    - [Loading into models you already have](#loading-into-models-you-already-have)
    - [Reading loaded relationships](#reading-loaded-relationships)
- [Creating and updating related models](#creating-related-models)
- [Attaching and syncing join rows](#attaching-and-syncing-join-rows)
- [Reading join-row columns](#reading-join-row-columns)
    - [Filtering and ordering by join-row columns](#filtering-by-join-row-columns)
    - [Writing join-row columns](#writing-join-row-columns)
- [Polymorphic relationships](#polymorphic-relationships)
    - [Declaring polymorphic relationships](#declaring-polymorphic-relationships)
    - [Loading polymorphic relationships](#loading-polymorphic-relationships)
    - [Filtering by the model a relationship refers to](#filtering-polymorphic-relationships)
    - [Writing polymorphic relationships](#writing-polymorphic-relationships)
    - [Many-to-many polymorphic relationships](#many-to-many-polymorphic-relationships)
- [Serializing relationships](#serializing-relationships)

<a name="introduction"></a>
## Introduction

Tables are often related to each other: a blog post has an author and many comments. Relationships let you declare these connections on your [models](models.md) once, then load, filter, and create related models without writing join queries by hand.

A relationship is a field on a model annotated with an attribute such as `#[has_many]`. This `Post` is owned by a user and has many comments:

```rust
// src/models/post.rs
use laravel::model::{BelongsTo, HasMany, model};
use laravel::time::Timestamp;

use crate::models::{Comment, User};

#[model]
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

Declaring a relationship gives you three ways to interact with it:

| Expression | Purpose |
| --- | --- |
| `post.comments` | The eager-loaded comments on the model; reading them runs no query |
| `post.comments()` | A query builder scoped to this post's comments |
| `Post::comments` | The relationship descriptor passed to `with`, `has`, and `with_count`, with `.count()` for filtering by related count |

This handler uses all three, eager loading the post's author and comments and counting approved comments in a separate query:

```rust
use laravel::inertia::{self, props};
use laravel::prelude::*;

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

Annotate a model field with the relationship attribute and matching wrapper type:

| Attribute | Field type | Reads like |
| --- | --- | --- |
| `#[belongs_to]` | `BelongsTo<User>` or `BelongsTo<Option<User>>` | `User` or `Option<User>` |
| `#[has_one]` | `HasOne<Profile>` or `HasOne<Option<Profile>>` | `Profile` or `Option<Profile>` |
| `#[has_many]` | `HasMany<Post>` | `[Post]` |
| `#[belongs_to_many]` | `BelongsToMany<Tag>`, or `BelongsToMany<Role, Membership>` with [join-row columns](#reading-join-row-columns) | `[Tag]`, or `[Joined<Role, Membership>]` |
| `#[has_one(latest_of_many)]` | `HasOne<Option<Order>>`, with [one row picked from many](#has-one-of-many) | `Option<Order>` |
| `#[has_one_through(Mechanic::car, Car::owner)]` | `HasOneThrough<Owner>` or `HasOneThrough<Option<Owner>>` | `Owner` or `Option<Owner>` |
| `#[has_many_through(Project::environments, Environment::deployments)]` | `HasManyThrough<Deployment>` | `[Deployment]` |
| `#[morph_to]` | `MorphTo<Commentable>` or `MorphTo<Option<Commentable>>` using a [`#[morph]` enum](#polymorphic-relationships) | `Commentable` or `Option<Commentable>` |
| `#[morph_one(Image::imageable)]` | `MorphOne<Image>` or `MorphOne<Option<Image>>` | `Image` or `Option<Image>` |
| `#[morph_many(Comment::commentable)]` | `MorphMany<Comment>` | `[Comment]` |
| `#[morph_to_many(Tagging::taggable)]` | `MorphToMany<Tag>` or `MorphToMany<Tag, Tagging>` | `[Tag]` or `[Joined<Tag, Tagging>]` |
| `#[morphed_by_many(Tagging::taggable)]` | `MorphedByMany<Post>` or `MorphedByMany<Post, Tagging>` | `[Post]` or `[Joined<Post, Tagging>]` |

Relationship fields are not database columns, and queries return them unloaded by default until you request them through [eager loading](#eager-loading).

<a name="belongs-to"></a>
### Belongs to

A `#[belongs_to]` relationship links a foreign key column on the current model to another model's primary key. By convention, Laravel appends `_id` to the field name, so `user` reads `user_id`:

```rust
use laravel::model::{BelongsTo, model};

use crate::models::User;

#[model]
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

Use `BelongsTo<Option<User>>` whenever the foreign key is nullable (like `editor_id` above) or the referenced record might not exist, since eager loading a non-optional `BelongsTo<User>` returns an error if the parent row is missing.

If your table uses non-standard column names, specify them explicitly. `foreign_key` is the column on this model, and `owner_key` is the referenced column on the related model. Here, `author` matches the post's `author_email` column against the user's `email` column:

```rust
#[belongs_to(foreign_key = "author_email", owner_key = "email")]
pub author: BelongsTo<User>,
```

<a name="has-one-and-has-many"></a>
### Has one and has many

A `#[has_many]` relationship is the inverse of `#[belongs_to]`. For example, a user has many posts where each post's `user_id` column stores the user's primary key. By default, Laravel expects the foreign key on the child table to match the parent struct's snake-case name plus `_id` (`user_id` for `User`, `blog_post_id` for `BlogPost`):

```rust
// src/models/user.rs
use laravel::auth::Authenticatable;
use laravel::model::{HasMany, model};

use crate::models::Post;

#[model]
#[derive(Authenticatable)]
pub struct User {
    pub id: i64,
    pub name: String,
    pub email: String,
    // Other fields...

    #[has_many]
    pub posts: HasMany<Post>,
}
```

A `#[has_one]` relationship follows the same naming convention when at most one related row exists per parent, such as a `Profile` with a `user_id` column. Wrap the target type in `Option` (`HasOne<Option<Profile>>`) whenever a record may not exist, because loading a non-optional `HasOne<Profile>` fails if no profile is found:

```rust
#[has_one]
pub profile: HasOne<Option<Profile>>,
```

If the foreign key or parent key uses a non-default column name, override them with `foreign_key` and `local_key`. For example, this matches posts whose `author_email` column equals the user's `email`:

```rust
#[has_many(foreign_key = "author_email", local_key = "email")]
pub authored_posts: HasMany<Post>,
```

<a name="belongs-to-many"></a>
### Belongs to many

Many-to-many relationships connect models in both directions through an intermediate join table. For example, a post may have many tags, and each tag may belong to many posts:

```rust
// src/models/post.rs
use laravel::model::{BelongsToMany, model};

use crate::models::Tag;

#[model]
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
pub struct Tag {
    pub id: i64,
    pub name: String,
}
```

By default, Laravel infers the join table and foreign key column names as follows:

| Option | Default | For `Post` and `Tag` |
| --- | --- | --- |
| `table` | Both model names in snake case, sorted alphabetically and joined by `_` | `post_tag` |
| `parent_column` | This model's snake-case name plus `_id` | `post_id` |
| `related_column` | The related model's snake-case name plus `_id` | `tag_id` |

Create the join table in a [migration](migrations.md), adding a unique index on the pair of foreign keys so the same tag cannot be attached to a post twice:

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

To customize the join table or column names, pass them as attribute arguments:

```rust
#[belongs_to_many(table = "role_user", parent_column = "member_id", related_column = "role_id")]
pub roles: BelongsToMany<Role>,
```

<a name="has-one-of-many"></a>
### Has one of many

When a model has many related rows, you often need easy access to a single standout record, such as a user's most recent order. Declare a `#[has_one(latest_of_many)]` relationship alongside the `#[has_many]` relationship:

```rust
// src/models/user.rs
use laravel::model::{HasMany, HasOne, model};

use crate::models::Order;

#[model]
pub struct User {
    pub id: i64,
    // ...

    #[has_many]
    pub orders: HasMany<Order>,
    #[has_one(latest_of_many)]
    pub latest_order: HasOne<Option<Order>>,
}
```

`latest_of_many` selects the order with the largest primary key, while `oldest_of_many` selects the smallest. Declare the field as `HasOne<Option<Order>>` unless every user is guaranteed to have an order. To order by another column instead of the primary key, pass the column to `latest_of_many`, `oldest_of_many`, or `of_many`:

```rust
#[has_one(latest_of_many = Order::placed_at)]
pub latest_order: HasOne<Option<Order>>,
#[has_one(of_many(Order::price, max))]
pub largest_order: HasOne<Option<Order>>,
```

`of_many` accepts either `max` or `min`. Ties are broken by the larger primary key for `max` and `latest_of_many`, and by the smaller primary key for `min` and `oldest_of_many`. Rows where the ordering column is `NULL` are excluded. `#[morph_one]` and `#[has_one_through]` accept the same options, such as `#[morph_one(Image::imageable, latest_of_many)]`.

A has-one-of-many relationship works like any other `#[has_one]` with `with`, `with_count`, and `has_where`. Conditions apply specifically to the single selected row, so this query finds users whose latest order is pending rather than users who have any pending order:

```rust
use crate::models::{Order, User};

let waiting = User::query()
    .has_where(User::latest_order, Order::status.eq("pending"))
    .with(User::latest_order)
    .get()
    .await?;
```

[Constrained eager loads](#constraining-eager-loads) also apply after the row is chosen: `User::latest_order.query(|orders| orders.filter(..))` picks the latest order first and loads it only if it satisfies the filter. If you want the latest order *among* rows matching a condition (such as the latest paid order), declare a [`filter`](#filtered-relationships) on the relationship attribute so the filter runs before the selection.

<a name="filtered-relationships"></a>
### Filtered relationships

Sometimes you want a named relationship that exposes only a subset of related rows, such as a user's published posts or admin roles. Pass a `filter` condition to the relationship attribute alongside the unfiltered relationship:

```rust
// src/models/user.rs
use laravel::model::{HasMany, model};

use crate::models::Post;

#[model]
pub struct User {
    pub id: i64,
    // ...

    #[has_many]
    pub posts: HasMany<Post>,
    #[has_many(filter = !Post::published_at.is_null())]
    pub published_posts: HasMany<Post>,
}
```

A filtered relationship behaves like any `#[has_many]`: `user.published_posts()`, `with`, `with_count`, `has`, `has_where`, and `doesnt_have_where` all restrict themselves to matching rows automatically. For example, this query retrieves every user with at least one published post along with those published posts:

```rust
use crate::models::User;

let authors = User::query()
    .has(User::published_posts)
    .with(User::published_posts)
    .get()
    .await?;
```

The `filter` expression uses typed columns as in `query().filter(...)`, so column names and value types are verified at compile time. You may combine conditions with `&` or call a [scope](models.md#scopes) such as `filter = Post::published()`. Every relationship attribute except `#[morph_to]` supports `filter`.

On `#[belongs_to_many]`, `filter` may also constrain columns on the [join row](#reading-join-row-columns). For example, this relationship returns only roles where the user's `role_user` membership has `level = "admin"`:

```rust
#[belongs_to_many(filter = Membership::level.eq("admin"))]
pub admin_roles: BelongsToMany<Role, Membership>,
```

Creating records through a filtered relationship automatically populates any columns constrained with `eq` so the inserted row satisfies the filter: `create!(post.approved_comments() { body: "Thanks!" })` sets `approved` to `true`, and `user.admin_roles().attach(&role)` sets `level` to `"admin"` on the join row. Non-equality filters are not populated automatically, so a post created via `published_posts` remains a draft unless you set `published_at`.

Write methods on a filtered `#[belongs_to_many]` (`detach`, `sync`, `toggle`, and `update_join_row`) affect only join rows matching the filter, so `user.admin_roles().sync(&input.role_ids)` leaves the user's non-admin roles intact. Because a user has only one `role_user` row per role, attaching a role the user already holds at another level violates the unique index; update that row's level via `user.roles().update_join_row(..)` instead.

Filters compose cleanly across other relationship features: `#[has_one(latest_of_many, filter = !Post::published_at.is_null())]` selects the latest published post, `#[has_many_through(User::published_posts, Post::comments)]` fetches comments only on published posts, and [nested route bindings](models.md#nested-models) scoped through a filtered relationship resolve only matching rows.

<a name="has-many-through"></a>
### Has one through and has many through

A through relationship reaches distant rows via an intermediate model. For example, suppose a project has many environments and each environment has many deployments. Even though `deployments` does not reference `projects` directly, a project can query all of its deployments through its environments:

```rust
// src/models/project.rs
use laravel::model::{HasMany, HasManyThrough, model};

use crate::models::{Deployment, Environment};

#[model]
pub struct Project {
    pub id: i64,
    pub name: String,

    #[has_many]
    pub environments: HasMany<Environment>,
    #[has_many_through(Project::environments, Environment::deployments)]
    pub deployments: HasManyThrough<Deployment>,
}
```

```rust
// src/models/environment.rs
use laravel::model::{HasMany, model};

use crate::models::Deployment;

#[model]
pub struct Environment {
    pub id: i64,
    pub project_id: i64,
    pub name: String,

    #[has_many]
    pub deployments: HasMany<Deployment>,
}
```

`#[has_many_through]` references two existing relationships: the parent's relationship to the intermediate model, followed by the intermediate model's relationship to the target model. Both steps may be `#[has_one]`, `#[has_many]`, `#[morph_one]`, or `#[morph_many]` (excluding [has-one-of-many](#has-one-of-many) relationships). Because keys are inherited from those two relationships, through attributes take no key options; they do accept [`filter`](#filtered-relationships), and `#[has_one_through]` accepts `of_many` options. Mismatched or unsupported relationship steps fail at compile time.

`#[has_one_through]` follows the same pattern when at most one related row exists, such as reaching a car's owner through a mechanic's car:

```rust
#[has_one]
pub car: HasOne<Option<Car>>,
#[has_one_through(Mechanic::car, Car::owner)]
pub car_owner: HasOneThrough<Option<Owner>>,
```

To pick one of many rows through the intermediate model (such as a project's latest deployment across all environments), place the [`latest_of_many`](#has-one-of-many) option directly on `#[has_one_through(Project::environments, Environment::deployments, latest_of_many)]` rather than referencing a `latest_of_many` relationship as the second step.

A through relationship queries and eager-loads like `#[has_many]` or `#[has_one]`: `project.deployments` reads loaded deployments, `project.deployments()` builds a query, and `Project::deployments` works with `with`, `has`, and `with_count`. Because the query joins the intermediate table, you may also filter on its columns (for example, fetching only deployments in the production environment):

```rust
let deployments = project.deployments().filter(Environment::name.eq("production")).get().await?;
```

A through relationship is read-only because it cannot determine which intermediate environment should own a new deployment. Create deployments through their environment instead, such as `create!(environment.deployments() { .. })`. Attempting to create through `project.deployments()` fails before inserting anything and returns an error naming `Environment::deployments`.

<a name="querying-related-models"></a>
## Querying related models

Calling a relationship as a method returns a query builder already scoped to that parent model. For example, `user.posts()` returns a `db::Builder<Post>` restricted to that user's posts, supporting every [query builder](queries.md) clause. This handler returns the signed-in user's drafts, newest first:

```rust
use laravel::prelude::*;

use crate::models::{Post, User};

pub async fn drafts(Authenticated(user): Authenticated<User>) -> laravel::Result<Json<Vec<Post>>> {
    let drafts = user.posts().filter(Post::published_at.is_null()).order_by(Post::created_at.desc()).get().await?;

    Ok(Json(drafts))
}
```

Counting and deleting related rows follow the same pattern:

```rust
let count = user.posts().count().await?;

user.posts().filter(Post::votes.lt(-10)).delete().await?;
```

Because Laravel wraps each `filter` call in its own parentheses, combining conditions with `|` still restricts results to that user's posts: `user.posts().filter(Post::votes.gt(100) | Post::title.eq("Hello"))` will never match another user's post.

On a `#[belongs_to_many]` relationship, the method returns `model::ManyToMany`, which exposes both [join-table writes](#attaching-and-syncing-join-rows) and shortcuts like `get()` and `count()`. To chain additional query clauses such as `filter` or `order_by`, call `query()` first:

```rust
let post = Post::find_or_fail(1).await?;

let tags = post.tags().query().order_by(Tag::name).get().await?;
```

<a name="filtering-by-related-rows"></a>
## Filtering by related rows

You can filter a model query based on whether related records exist using `has`, `has_where`, `doesnt_have`, and `doesnt_have_where`:

```rust
use crate::models::{Post, User};

let authors = User::query().has(User::posts).get().await?;
let popular = User::query().has_where(User::posts, Post::votes.gt(10)).get().await?;
let lurkers = User::query().doesnt_have(User::posts).get().await?;
let unrecognized = User::query().doesnt_have_where(User::posts, Post::votes.gt(10)).get().await?;
```

| Method | Matches models that have |
| --- | --- |
| `has(User::posts)` | At least one post |
| `has_where(User::posts, condition)` | At least one post matching `condition` |
| `doesnt_have(User::posts)` | No posts |
| `doesnt_have_where(User::posts, condition)` | No post matching `condition` (including models with no posts at all) |

`User::posts.exists()` produces the same check as a composable `db::Condition`, allowing you to combine it with `|`, `&`, and `!` or nest it inside `has_where`. For example, these queries find users who either have a post or a `@laravel.com` address, and users who have at least one post with comments:

```rust
let users = User::query().filter(User::posts.exists() | User::email.ends_with("@laravel.com")).get().await?;
let commented = User::query().has_where(User::posts, Post::comments.exists()).get().await?;
```

`exists_where` builds the condition form of `has_where` so you can combine it with `|` or other filters. For example, this finds users who either have a post with more than 10 votes or a `@laravel.com` address:

```rust
let users = User::query()
    .filter(User::posts.exists_where(Post::votes.gt(10)) | User::email.ends_with("@laravel.com"))
    .get()
    .await?;
```

<a name="filtering-by-the-number-of-related-rows"></a>
### Filtering by the number of related rows

When checking for at least one related row isn't enough (such as a leaderboard listing authors with three or more posts), use `User::posts.count()` and compare it against a number:

```rust
use crate::models::{Post, User};

let prolific = User::query().filter(User::posts.count().ge(3)).get().await?;
```

To count only related rows matching a condition, use `count_where`. For example, this finds users who have at least three posts with more than 10 votes:

```rust
let popular = User::query()
    .filter(User::posts.count_where(Post::votes.gt(10)).ge(3))
    .get()
    .await?;
```

Because count comparisons return a standard `db::Condition`, you can combine them with `|` or nest them inside `has_where`. These queries find users who have either exactly one post or a `@laravel.com` address, and users who have a post with at least five comments:

```rust
let users = User::query().filter(User::posts.count().eq(1) | User::email.ends_with("@laravel.com")).get().await?;
let discussed = User::query().has_where(User::posts, Post::comments.count().ge(5)).get().await?;
```

You may also pass a relationship count to `order_by` to sort models by how many related records they have. For example, this retrieves the ten users with the most posts:

```rust
let busiest = User::query().order_by(User::posts.count().desc()).limit(10).get().await?;
```

Relationship counts support `eq`, `ne`, `lt`, `le`, `gt`, `ge`, and `between` with whole numbers.

<a name="eager-loading"></a>
## Eager loading

Suppose you list 25 posts alongside each author's name. Querying each post's author inside the loop would run 26 queries: one for the posts and one per author. Eager loading reduces this to two queries. Pass a relationship to `with` to load it across every model returned by the query:

```rust
use crate::models::Post;

let posts = Post::query().with(Post::user).get().await?;

for post in &posts {
    println!("{} by {}", post.title, post.user.name);
}
```

Laravel runs the `posts` query first, then runs a single query to fetch all referenced users and populates each post's `user` field. To eager-load multiple relationships at once, pass them in a tuple such as `.with((Post::user, Post::comments))` (one query runs per relationship).

<a name="nested-eager-loading"></a>
### Nested eager loading

To eager-load relationships of related models, chain `with` on the relationship descriptor. For example, this loads every user's posts along with each post's comments and tags:

```rust
use crate::models::{Post, User};

let users = User::query()
    .with(User::posts.with((Post::comments, Post::tags)))
    .get()
    .await?;
```

<a name="constraining-eager-loads"></a>
### Constraining eager loads

To filter, sort, or limit the related records fetched during eager loading, pass a closure to the relationship's `query` method. For example, this loads each user's three most recent published posts:

```rust
use crate::models::{Post, User};

let users = User::query()
    .with(User::posts.query(|posts| {
        posts.filter(!Post::published_at.is_null()).order_by(Post::published_at.desc()).limit(3)
    }))
    .get()
    .await?;
```

`limit` and `offset` inside an eager load apply per parent record rather than globally, so every user receives up to three posts. Always include an `order_by` when limiting an eager load so the selection is deterministic.

You may chain `with` and `query` in either order, so `User::posts.with(Post::comments).query(|posts| posts.limit(3))` loads the comments for each user's three loaded posts.

<a name="counting-related-rows"></a>
### Counting related rows

To retrieve the number of related records without loading the records themselves, call `with_count` on the query and read the result with `count()` on the relationship field:

```rust
use crate::models::Post;

let posts = Post::query().with_count(Post::comments).get().await?;

for post in &posts {
    println!("{} has {} comments", post.title, post.comments.count());
}
```

Pass a constrained relationship to count only a subset of related rows. For example, this counts each post's approved comments:

```rust
use crate::models::{Comment, Post};

let posts = Post::query()
    .with_count(Post::comments.query(|comments| comments.filter(Comment::approved.eq(true))))
    .get()
    .await?;
```

<a name="other-aggregate-functions"></a>
### Sums, extremes, averages, and existence

Alongside counts, Laravel can compute sums, averages, minimums, and maximums over a related model's columns without loading the related rows. For example, an author directory can fetch each user's total post votes and most recent publication timestamp by calling `with_sum`, `with_max`, `with_min`, or `with_avg` and reading the value from the matching method on the relationship field:

```rust
use laravel::time::Timestamp;

use crate::models::{Post, User};

let users = User::query()
    .with_sum(User::posts, Post::votes)
    .with_max(User::posts, Post::published_at)
    .get()
    .await?;

for user in &users {
    let votes: i64 = user.posts.sum(Post::votes);
    let latest: Option<Timestamp> = user.posts.max(Post::published_at);
}
```

The return type depends on the aggregate and column type:

| Method | Columns | Return type |
| --- | --- | --- |
| `sum(column)` | Numeric columns | `i64` for integers, `f64` for floats, `Decimal` for decimals (`0` when no related rows exist) |
| `avg(column)` | Numeric columns | `Option<f64>` |
| `max(column)`, `min(column)` | Numbers, text, dates, and times | `Option<T>` for the column's inner type |

Use `with_exists` to check whether any related row exists and read the boolean via `exists()`. Like `with_count`, it accepts a single relationship or a tuple:

```rust
let users = User::query().with_exists((User::posts, User::profile)).get().await?;

let writers = users.iter().filter(|user| user.posts.exists()).count();
```

Constrained relationships work with every aggregate method, and you may also aggregate [join-row columns](#reading-join-row-columns) such as `with_max(User::roles, Membership::expires_at)`. A single relationship field can store multiple computed aggregates simultaneously (for example, both `with_count(User::posts)` and `with_sum(User::posts, Post::votes)`).

Because model queries hydrate every column of the model, they do not expose `select` or `add_select`. These relationship aggregate methods cover most summary views; for arbitrary custom projections, query [`db::table`](queries.md#retrieving-rows) into a struct deriving `db::FromRow`.

<a name="loading-into-models-you-already-have"></a>
### Loading into models you already have

When you already hold a model (such as one injected via [route model binding](models.md#route-model-binding)) or a `Vec` of models, call `load` with any relationship or tuple accepted by `with`:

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

`load` always executes its query and replaces any previously loaded values. When some models may already have a relationship loaded, use `load_missing` instead. For example, if a helper renders posts with their authors and some callers have already eager-loaded `Post::user`, `load_missing` queries only the missing authors and skips the query altogether when every post already has one:

```rust
use laravel::inertia::{self, props};

use crate::models::Post;

pub async fn render_feed(mut posts: Vec<Post>) -> laravel::Result<inertia::Response> {
    posts.load_missing(Post::user).await?;

    inertia::render("Posts/Feed", props! { posts })
}
```

Nested relationships also skip already-loaded relations at each level. This loads posts for users that haven't loaded them yet, then loads comments for every post missing them, including posts that were already loaded:

```rust
users.load_missing(User::posts.with(Post::comments)).await?;
```

`load_count` counts related rows on models you already hold, mirroring `with_count` on queries. `load_exists`, `load_sum`, `load_max`, `load_min`, and `load_avg` also work on single models and `Vec` slices. This handler shows a user from route model binding with their post count and total votes:

```rust
use laravel::inertia::{self, props};

use crate::models::{Post, User};

pub async fn show(mut user: User) -> laravel::Result<inertia::Response> {
    user.load_count(User::posts).await?;
    user.load_sum(User::posts, Post::votes).await?;

    inertia::render("Users/Show", props! { user })
}
```

You may also call these loaders on an already-loaded relationship field, for example counting each post's comments after loading a user's posts:

```rust
user.load(User::posts).await?;
user.posts.load_count(Post::comments).await?;
```

Having a count from [`with_count`](#counting-related-rows) does not mark the relationship itself as loaded, so `load_missing` will still load the related models. Constraints passed to `load_missing` apply only to models that do not yet have the relationship loaded; models that already hold loaded records keep them unchanged unless you call `load`.

<a name="reading-loaded-relationships"></a>
### Reading loaded relationships

Once loaded, a relationship field dereferences directly to its underlying value (`User` for `BelongsTo<User>`, `&[Comment]` for `HasMany<Comment>`):

```rust
let post = Post::query().with((Post::user, Post::comments)).find_or_fail(1).await?;

let author = &post.user.name;
let count = post.comments.len();

for comment in &post.comments {
    // ...
}
```

Accessing a relationship that has not been loaded panics with a message naming the missing eager load:

```text
Post::comments isn't loaded; add `.with(Post::comments)` to the query
```

When a relationship might or might not have been loaded, use these non-panicking accessors:

| Method | Returns |
| --- | --- |
| `is_loaded()` | Whether the relationship is currently loaded |
| `try_loaded()` | `Some(&value)` if loaded, or `None` |
| `count()` | The count from [`with_count`](#counting-related-rows), or the loaded slice length on `HasMany` / `BelongsToMany` |
| `exists()` | Whether any related row exists, from `with_exists`, `with_count`, or the loaded models |
| `sum(column)`, `max(column)`, `min(column)`, `avg(column)` | The aggregate from [`with_sum` and its relatives](#other-aggregate-functions) |

Reading an aggregate that was not requested also panics with the exact call to add, such as `` add `.with_max(User::posts, Post::votes)` to the query ``.

<a name="creating-related-models"></a>
## Creating and updating related models

To insert a child record belonging to an existing parent, pass the parent's relationship query to `create!`. Laravel populates the foreign key (`post_id`) automatically:

```rust
use laravel::model::create;
use laravel::prelude::*;

use crate::models::{Post, User};

pub async fn store(post: Post, Authenticated(user): Authenticated<User>) -> laravel::Result<Redirect> {
    create!(post.comments() { body: "First!", user: &user }).await?;

    Ok(Redirect::back())
}
```

Relationship creates also accept a [fill struct](models.md#fill-structs) (`create!(post.comments() { ..input })`) or a list of records:

```rust
let comments = create!([
    post.comments() { body: "One", user: &user },
    post.comments() { body: "Two", user: &user },
])
.await?;
```

On a `#[belongs_to_many]` relationship, `create!` inserts both the new related model and its linking row in the join table:

```rust
let tag = create!(post.tags() { name: "Rust" }).await?;
```

When you need to build the insert dynamically, call `post.comments().create()` for a pre-populated create builder, or `create_many` to insert a list of builders or fill structs inside one transaction:

```rust
let comment = post.comments().create().body("Nice post!").user(&user).await?;
let tags = post.tags().create_many([Tag::create().name("Rust"), Tag::create().name("Laravel")]).await?;
```

To insert a parent and its related models in a single call, check out [Creating related models together](models.md#creating-related-models-together).

To reassign a `#[belongs_to]` relationship to a different parent (such as transferring a post to another author), assign the new parent model inside `update!`:

```rust
use laravel::model::update;

update!(post { user: &user }).await?;
```

Laravel updates `user_id` in the database and refreshes `post.user` in memory so you can read it immediately without another query.

<a name="attaching-and-syncing-join-rows"></a>
## Attaching and syncing join rows

A `#[belongs_to_many]` method also writes the join table. When a user saves a post with the tags they picked, `sync` links exactly those tags:

```rust
use laravel::prelude::*;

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

To set extra columns on join rows as you link them, pass pairs of models and their column maps. `attach` and `toggle` write those columns on newly inserted rows, and `sync` updates them on every retained row as well:

```rust
post.tags().attach((&rust, db::values! { pinned: true })).await?;
post.tags().sync([(&release, db::values! { pinned: true }), (&rust, db::values! { pinned: false })]).await?;
```

To read these columns back with the tags, and to have the compiler check their names and types, describe them in a [join row](#reading-join-row-columns).

`sync` and `toggle` return a `model::SyncChanges` struct listing the `attached`, `detached`, and `updated` keys:

```rust
let changes = post.tags().sync([2, 3]).await?;

if !changes.attached.is_empty() {
    // Notify followers of the new tags...
}
```

<a name="reading-join-row-columns"></a>
## Reading join-row columns

A join table often holds more than the two foreign keys. For example, a user's role may expire via an `expires_at` column on `role_user`. To read extra join columns alongside related models, define a struct annotated with `#[join_row]` containing a field for each column:

```rust
// src/models/membership.rs
use laravel::model::join_row;
use laravel::time::Timestamp;

/// A row of `role_user`: a user's role, and when it expires.
#[join_row(table = "role_user")]
pub struct Membership {
    pub level: String,
    pub expires_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
```

List only the join-table columns you care about. By convention, the table name is the snake-case struct name (such as `role_user` for `RoleUser`); use `#[join_row(table = "..")]` to specify a different table name. Field types, `#[column("..")]`, `#[default]`, and `created_at` / `updated_at` timestamps work like model fields, and `#[join_row]` automatically derives `Clone`, `Debug`, and `Serialize` so join attributes serialize under a `join` key.

Pass the join-row struct as the second type parameter on both sides of the relationship (the relationship automatically inherits the table name from the join row):

```rust
// src/models/user.rs
use laravel::model::{BelongsToMany, model};

use crate::models::{Membership, Role};

#[model]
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
pub struct Role {
    pub id: i64,
    pub name: String,

    #[belongs_to_many]
    pub users: BelongsToMany<User, Membership>,
}
```

Eager loading populates each item of `user.roles` as a `model::Joined<Role, Membership>`, which dereferences to `Role` and exposes the join-table attributes on `.join`:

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

Because `Joined<Role, Membership>` dereferences to `Role`, role methods work directly on it, `&Joined<Role, Membership>` passes anywhere `&Role` is expected, and relationship writes accept it directly (such as `user.roles().detach(&user.roles[0])`).

To query a user's roles together with their join rows without hydrating them onto `user` (for example, when paginating a long list), call `joined()` on the relationship, chain optional clauses with `query`, and finish with `get`, `first`, `paginate`, `simple_paginate`, or `cursor`:

```rust
let roles = user
    .roles()
    .joined()
    .query(|roles| roles.order_by(Membership::created_at.desc()))
    .paginate(15)
    .await?;
```

`find` and `find_or_fail` fetch a single attached model along with its join row by primary key, with `find` returning `None` if the records are not linked:

```rust
let expires_at = user
    .roles()
    .joined()
    .find(2)
    .await?
    .and_then(|role| role.join.expires_at);
```

Calling `user.roles().get()` directly continues to return plain `Role` models without join rows.

<a name="filtering-by-join-row-columns"></a>
### Filtering and ordering by join-row columns

`#[join_row]` generates typed column constants (such as `Membership::expires_at`) that work in any query joining the pivot table: relationship queries, constrained eager loads, `has_where`, `doesnt_have_where`, and `with_count`. You may define reusable query scopes and instance methods directly on the join-row struct:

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
let lapsed = User::query().doesnt_have_where(User::roles, Membership::current()).get().await?;
```

Once `user.roles` is loaded, `is_current` lets you filter expired roles in memory:

```rust
let expired: Vec<&str> = user
    .roles
    .iter()
    .filter(|role| !role.join.is_current())
    .map(|role| role.name.as_str())
    .collect();
```

To check whether a user holds an active role without loading all of their roles (for instance inside an authorization policy), filter the relationship query and call `exists`:

```rust
let is_admin = user
    .roles()
    .query()
    .filter(Role::name.eq("admin") & Membership::current())
    .exists()
    .await?;
```

`latest`, `oldest`, `pluck`, and `value` accept join-row columns as well:

```rust
let newest: Vec<String> = user
    .roles()
    .query()
    .latest(Membership::created_at)
    .pluck(Role::name)
    .await?;
```

<a name="writing-join-row-columns"></a>
### Writing join-row columns

To populate join-table columns in `attach`, `sync`, `toggle`, or `update_join_row` with compile-time type checking, pair each related model with `joined!`. Standard Rust field shorthand works here as well:

```rust
use laravel::model::joined;
use laravel::prelude::*;

#[laravel::form]
#[validate(anyone)]
pub struct GrantRole {
    pub level: String,
}

pub async fn grant(
    user: User,
    role: Role,
    Valid(GrantRole { level }): Valid<GrantRole>,
) -> laravel::Result<Redirect> {
    user.roles()
        .attach((
            &role,
            joined!(Membership {
                level,
                expires_at: laravel::now().plus(30.days()),
            }),
        ))
        .await?;

    Ok(Redirect::back())
}
```

Pass an array of pairs to `sync`, or pass the related model and `joined!` values to `update_join_row`:

```rust
user.roles()
    .sync([
        (1, joined!(Membership { level: "owner", expires_at: None })),
        (2, joined!(Membership { level: "member", expires_at: laravel::now().plus(7.days()) })),
    ])
    .await?;

user.roles().update_join_row(&role, joined!(Membership { expires_at: None })).await?;
```

For partial updates such as `PATCH` forms, define a [fill struct](models.md#fill-structs) targeting the join row with [`Sometimes`](models.md#updating-only-the-fields-a-request-sends) fields and spread `..input` at the end of `joined!` so omitted fields keep their existing values:

```rust
use laravel::prelude::*;
use laravel::validation::Sometimes;

#[laravel::form(fills = Membership)]
#[validate(anyone)]
pub struct EditMembership {
    pub level: Sometimes<String>,
    pub expires_at: Sometimes<Option<Timestamp>>,
}

pub async fn update(
    user: User,
    role: Role,
    Valid(input): Valid<EditMembership>,
) -> laravel::Result<Redirect> {
    user.roles().update_join_row(&role, joined!(Membership { ..input })).await?;

    Ok(Redirect::back())
}
```

When the join columns to write depend on runtime logic, call `Membership::values()` for a fluent builder with column setters and `.fill(input)`, which can be passed anywhere `joined!` is accepted:

```rust
let mut values = Membership::values().fill(input);

if role.name == "admin" {
    values = values.expires_at(laravel::now().plus(30.days()));
}

user.roles().update_join_row(&role, values).await?;
```

To create a new role and attach it with join-row columns atomically, wrap both writes in a [transaction](database.md#transactions):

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

<a name="polymorphic-relationships"></a>
## Polymorphic relationships

Sometimes one model can attach to multiple parent types, such as users commenting on both blog posts and videos. Rather than creating separate `comments` tables, a polymorphic relationship stores every comment in one table, recording each parent's type and key.

The `comments` table holds a type column and a key column for the parent. The schema builder's `morphs` helper adds both columns and indexes the pair:

```rust
tx.schema()
    .create("comments", |table| {
        table.id();
        table.text("body");
        table.morphs("commentable");
        table.timestamps();
    })
    .await?;
```

`morphs("commentable")` adds a string `commentable_type` column and a big integer `commentable_id` column. Use `uuid_morphs` or `ulid_morphs` when parents use UUID or ULID keys, and the `nullable_` variants when the parent is optional.

<a name="declaring-polymorphic-relationships"></a>
### Declaring polymorphic relationships

First, list every parent model a comment can attach to in an enum marked `#[morph]`, where each variant holds one model:

```rust
// src/models/comment.rs
use laravel::model::{MorphTo, MorphType, model, morph};
use laravel::time::Timestamp;

use crate::models::{Post, Video};

#[morph]
pub enum Commentable {
    Post(Post),
    Video(Video),
}

#[model]
pub struct Comment {
    pub id: i64,
    pub body: String,
    pub commentable_type: MorphType<Commentable>,
    pub commentable_id: i64,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,

    #[morph_to]
    pub commentable: MorphTo<Commentable>,
}
```

A `#[morph_to]` field reads the two columns named after it (`commentable_type` and `commentable_id`). If the parent is optional, wrap both columns and the relationship (`MorphTo<Option<Commentable>>`) in `Option`.

The type column stores each model's morph name, defaulting to the struct's snake-case name (`post` for `Post`, `blog_post` for `BlogPost`). To customize the stored name (for example, to preserve existing values in the database), annotate the model with `#[model(morph = "..")]`:

```rust
#[model(morph = "clip")]
pub struct Video {
    // ...
}
```

The `#[morph]` enum defines the complete set of allowed parents: `MorphType<Commentable>` only decodes and writes names listed in the enum (`post` and `clip`), and all models in the enum must share the same primary key type and distinct morph names. If you later rename a model struct, keep its original database identifier with `#[model(morph = "..")]`.

Next, declare the inverse relationship on each parent model by pointing `#[morph_many]` or `#[morph_one]` at the child's `#[morph_to]` descriptor (typos or unlisted parents fail at compile time):

```rust
// src/models/post.rs
use laravel::model::{MorphMany, MorphOne, model};

use crate::models::{Comment, Image};

#[model]
pub struct Post {
    pub id: i64,
    pub title: String,

    #[morph_many(Comment::commentable)]
    pub comments: MorphMany<Comment>,
    #[morph_one(Image::imageable)]
    pub image: MorphOne<Option<Image>>,
}
```

`#[morph_one]` follows the same pattern for a parent with at most one related row, such as a post's cover image. Both mirror `#[has_many]` and `#[has_one]`: `post.comments` holds loaded comments, `post.comments()` queries them, and `Post::comments` works with `with`, `has`, and `with_count`. They filter by the parent's morph type automatically so a video's comments never appear under a post sharing the same ID. `local_key` overrides the parent key column, and `#[morph_one]` supports [`latest_of_many`](#has-one-of-many) and the other `of_many` options.

<a name="loading-polymorphic-relationships"></a>
### Loading polymorphic relationships

Load a `#[morph_to]` relationship with `with` as you would a `#[belongs_to]`. The loaded field dereferences to the morph enum, so you can `match` on it to handle each parent type:

```rust
use crate::models::{Comment, Commentable};

pub async fn index() -> laravel::Result<inertia::Response> {
    let comments = Comment::query()
        .with(Comment::commentable)
        .order_by(Comment::created_at.desc())
        .limit(50)
        .get()
        .await?;

    for comment in &comments {
        let title = match &*comment.commentable {
            Commentable::Post(post) => post.title.as_str(),
            Commentable::Video(video) => video.name.as_str(),
        };
    }

    inertia::render("Comments/Index", props! { comments })
}
```

Loading a non-optional `MorphTo<Commentable>` fails if a comment points to a deleted parent; use `MorphTo<Option<Commentable>>` if orphaned records are possible.

To eager-load nested relationships specific to each parent variant, chain `morph_with` for each target model (relationships belonging to models outside the morph enum fail to compile):

```rust
let comments = Comment::query()
    .with(
        Comment::commentable
            .morph_with(Post::user)
            .morph_with((Video::channel, Video::tags)),
    )
    .get()
    .await?;
```

You may constrain one parent type's query with `query::<Post>(..)` (such as `Comment::commentable.query::<Post>(|posts| posts.with(Post::user))`). `load` and `load_missing` accept the same descriptors, and `comment.commentable().first()` fetches a single comment's parent on demand. Because `#[morph_to]` points to one record, passing it to `with_count` fails to compile; use `has` instead.

<a name="filtering-polymorphic-relationships"></a>
### Filtering by the model a relationship refers to

`has(Comment::commentable)` matches comments whose parent exists, while `doesnt_have` matches comments whose parent is missing. To filter on a specific parent type's columns, narrow the relationship with `of::<Post>()`:

```rust
let about_rust = Comment::query()
    .has_where(Comment::commentable.of::<Post>(), Post::title.contains("Rust"))
    .get()
    .await?;
```

`doesnt_have(Comment::commentable.of::<Post>())` matches only comments whose parent is a deleted post (skipping comments on videos), while `doesnt_have_where(Comment::commentable.of::<Post>(), Post::title.contains("Rust"))` also includes comments on posts whose title does not mention Rust.

To match across multiple parent types in one query, combine `exists_where` conditions with `|`:

```rust
let about_rust = Comment::query()
    .filter(
        Comment::commentable.of::<Post>().exists_where(Post::title.contains("Rust"))
            | Comment::commentable.of::<Video>().exists_where(Video::name.contains("Rust")),
    )
    .get()
    .await?;
```

To filter comments belonging to a specific model instance, use `is(&post)`. It matches both `commentable_type` and `commentable_id`, preventing collisions with a video sharing the same ID:

```rust
let comments = Comment::query().filter(Comment::commentable.is(&post)).get().await?;
```

Calling `post.comments()` queries the same rows from the parent side. To filter solely by parent type without a model instance, compare against `MorphType::of::<Video>()` (`Comment::commentable_type.eq(MorphType::of::<Video>())`).

<a name="writing-polymorphic-relationships"></a>
### Writing polymorphic relationships

Creating a comment through its parent's relationship populates both the type and ID columns automatically:

```rust
use laravel::model::create;

let comment = create!(post.comments() { body: "Great post!" }).await?;
```

You may also assign any model in the morph enum directly to the `#[morph_to]` field in `create!` or `update!`:

```rust
use laravel::model::{create, update};

let mut comment = create!(Comment { body: "Great video!", commentable: &video }).await?;

update!(comment { commentable: &post }).await?;
```

Laravel hydrates `comment.commentable` with the assigned model immediately, so reading it requires no extra query.

Nested creation works like `#[has_many]`: creating a post with inline comments populates `post.comments` as well as each comment's `commentable` field:

```rust
let post = create!(Post {
    title: "Hello",
    user: &user,
    comments: [Comment { body: "First!" }, Comment { body: "Second!" }],
})
.await?;
```

The `Post` inside each comment's `commentable` field does not carry its own loaded relationships, so `post.comments` is unloaded there. [Factory `has` calls](factories.md#has-one-and-has-many) hydrate `commentable` as well, whereas `post.comments().create()` returns only the comment's columns until you load `Comment::commentable`.

You may also pass a create builder or a [factory](factories.md#parents-in-a-definition) to a `#[morph_to]` field, inserting the parent first inside the same transaction (for example, `commentable: Post::factory()` inside a factory definition).

When a form lets users choose a polymorphic owner, accept `MorphType<Imageable>` and the ID as validated form fields and resolve the parent with `Imageable::find`. Because `MorphType` validates against the enum's morph names automatically, unknown types are rejected during validation:

```rust
use laravel::model::{MorphType, update};
use laravel::prelude::*;

use crate::models::{Image, Imageable};

#[laravel::form]
#[validate(anyone)]
pub struct ImageOwner {
    pub imageable_type: MorphType<Imageable>,
    pub imageable_id: i64,
}

pub async fn update(mut image: Image, Valid(input): Valid<ImageOwner>) -> laravel::Result<Redirect> {
    let owner = Imageable::find(input.imageable_type, input.imageable_id).await?.or_abort(404)?;

    update!(image { imageable: &owner }).await?;

    Ok(Redirect::back())
}
```

`Imageable::find` returns `None` when no matching row exists for that type and key.

<a name="many-to-many-polymorphic-relationships"></a>
### Many-to-many polymorphic relationships

Tags are a classic example of a polymorphic many-to-many relationship: posts and videos can share tags, and each tag can be applied to many posts and videos. One `taggables` join table stores every link, recording the tag's key alongside the tagged model's type and key:

```rust
tx.schema()
    .create("taggables", |table| {
        table.foreign_id("tag_id");
        table.morphs("taggable");
        table.timestamps();
    })
    .await?;
```

Because a join table has no standalone model for `#[morph_to]`, its [join row](#reading-join-row-columns) holds a `MorphKey<Taggable>` field mapping to `taggable_type` and `taggable_id`:

```rust
// src/models/tag.rs
use laravel::model::{MorphKey, MorphedByMany, join_row, model, morph};
use laravel::time::Timestamp;

use crate::models::{Post, Video};

#[morph]
pub enum Taggable {
    Post(Post),
    Video(Video),
}

#[join_row(table = "taggables")]
pub struct Tagging {
    pub taggable: MorphKey<Taggable>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[model]
pub struct Tag {
    pub id: i64,
    pub name: String,

    #[morphed_by_many(Tagging::taggable)]
    pub posts: MorphedByMany<Post>,
    #[morphed_by_many(Tagging::taggable)]
    pub videos: MorphedByMany<Video>,
}
```

On each taggable model, declare `#[morph_to_many]` pointing at the same `MorphKey` field:

```rust
// src/models/post.rs
use laravel::model::{MorphToMany, model};

use crate::models::{Tag, Tagging};

#[model]
pub struct Post {
    pub id: i64,
    pub title: String,

    #[morph_to_many(Tagging::taggable)]
    pub tags: MorphToMany<Tag, Tagging>,
}
```

The relationship inherits the join table name from `Tagging` and expects the related key column to be `tag_id` (override it with `related_column` on `#[morph_to_many]` or `parent_column` on `#[morphed_by_many]`). On `Tag`, declare one `#[morphed_by_many]` field per taggable model type.

Polymorphic many-to-many relationships support the same query and write methods as [`#[belongs_to_many]`](#belongs-to-many), automatically scoping every query and write by `taggable_type` so syncing a video's tags never touches a post's tags:

```rust
use laravel::model::create;

post.tags().sync([rust.id, laravel.id]).await?;
video.tags().attach(&rust).await?;

let tag = create!(post.tags() { name: "Tutorial" }).await?;
```

Just like `#[belongs_to_many]`, the second join-row type parameter is optional. `MorphToMany<Tag, Tagging>` attaches each tag's join row on `.join` (where `tag.join.taggable.morph()` and `tag.join.taggable.key()` read the morph pair), while `MorphToMany<Tag>` yields plain `Tag` models while still populating join-row timestamps and accepting [`joined!`](#writing-join-row-columns) values for extra columns.

<a name="serializing-relationships"></a>
## Serializing relationships

When a model is serialized to JSON, loaded relationships appear under their field names, while loaded aggregates appear with suffixes such as `_count`, `_exists`, `_sum_<column>`, and `_max_<column>` (for example, `posts_count`, `posts_sum_votes`, and `posts_max_published_at`). Unloaded relationships are omitted automatically so responses only contain data you explicitly loaded:

```rust
let user = User::query()
    .with(User::posts)
    .with_count(User::posts)
    .find_or_fail(1)
    .await?;

// {"id":1,"name":"Taylor","posts":[{"id":1,"user_id":1,"title":"Hello"}],"posts_count":1}
let json = serde_json::to_string(&user)?;
```

To serialize a model without any loaded relationships or aggregates, call `without_relations()`, which returns a copy containing only the model's columns:

```rust
// {"id":1,"name":"Taylor"}
let json = serde_json::to_string(&user.without_relations())?;
```

When a relationship includes a [join row](#reading-join-row-columns), each related model serializes with its pivot attributes nested under `join`:

```json
{"id":1,"name":"Taylor","roles":[{"id":2,"name":"admin","join":{"level":"owner","expires_at":null,"created_at":"2026-11-10T09:00:00Z","updated_at":"2026-11-10T09:00:00Z"}}]}
```

A loaded `#[morph_to]` relationship serializes directly as its underlying model without a wrapper tag; the type column, such as `"commentable_type":"post"`, indicates which model it represents:

```json
{"id":4,"body":"Great video!","commentable_type":"clip","commentable_id":1,"commentable":{"id":1,"name":"Intro"}}
```

A join row's `MorphKey` field serializes as an object with `type` and `id`, such as `"taggable":{"type":"post","id":1}`.

If a model specifies `#[serde(rename_all = "camelCase")]`, relationship and aggregate keys follow the same casing rule (for example, `blogPosts`, `blogPostsCount`, and `blogPostsSumVotes`).
