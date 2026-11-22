# Database: Pagination

- [Introduction](#introduction)
- [Basic usage](#basic-usage)
    - [Paginating query results](#paginating-query-results)
    - [Paginating models](#paginating-models)
    - [Cursor pagination](#cursor-pagination)
    - [Customizing pagination URLs](#customizing-pagination-urls)
    - [Multiple paginators per page](#multiple-paginators-per-page)
    - [Fetching a specific page](#fetching-a-specific-page)
    - [Manually creating a paginator](#manually-creating-a-paginator)
- [Displaying pagination results](#displaying-pagination-results)
    - [Converting results to JSON](#converting-results-to-json)
    - [Rendering links with Inertia](#rendering-links-with-inertia)
    - [Infinite scroll](#infinite-scroll)
    - [Rendering links in views](#rendering-links-in-views)
- [Paginator methods](#paginator-methods)

<a name="introduction"></a>
## Introduction

Your users table may start with a dozen rows, but a list of every user soon grows past what one response should hold. Laravel paginates [query builder](queries.md) results and [models](models.md) with no configuration. A paginator reads the current page from the request's `page` query parameter, fetches only that page's rows, and builds the links to the other pages. You may return a paginator from an API, pass it to an Inertia page, or render its links in a view.

<a name="basic-usage"></a>
## Basic usage

<a name="paginating-query-results"></a>
### Paginating query results

To paginate a query, call `paginate` with the number of items per page. Laravel derives the limit and offset from the request's `page` query parameter. Always apply an explicit `order_by` so rows stay on consistent pages across requests. This handler returns 15 subscribers per page as JSON:

```rust
use laravel::db;
use laravel::pagination::Paginator;
use laravel::prelude::*;
use serde::Serialize;

#[derive(db::FromRow, Serialize)]
pub struct Subscriber {
    id: i64,
    email: String,
}

pub async fn index() -> laravel::Result<Json<Paginator<Subscriber>>> {
    let subscribers = db::table("subscribers").order_by("email").paginate::<Subscriber>(15).await?;

    Ok(Json(subscribers))
}
```

`paginate` runs a second query to count matching rows so it can compute total pages. If you only show "Previous" and "Next" links, skip that count query with `simple_paginate`, which avoids counting every matching row on large tables and returns a `SimplePaginator`:

```rust
let subscribers = db::table("subscribers").order_by("id").simple_paginate::<Subscriber>(15).await?;
```

<a name="paginating-models"></a>
### Paginating models

Model queries also support `paginate`, requiring no type annotation because each row is already typed to the model:

```rust
use laravel::model::model;
use laravel::pagination::Paginator;
use laravel::prelude::*;
use laravel::time::Timestamp;

#[model]
pub struct Post {
    pub id: i64,
    pub title: String,
    pub published: bool,
    pub created_at: Timestamp,
}

pub async fn index() -> laravel::Result<Json<Paginator<Post>>> {
    let posts = Post::query()
        .filter(Post::published.eq(true))
        .order_by(Post::created_at.desc())
        .paginate(15)
        .await?;

    Ok(Json(posts))
}
```

A paginated model query loads the relations you name in [`with`](model-relationships.md), as `get` does. To send something other than the model, such as a smaller response struct, `map` the paginator's items:

```rust
#[derive(Serialize)]
pub struct PostSummary {
    id: i64,
    title: String,
}

let posts = Post::query()
    .order_by(Post::id.desc())
    .paginate(15)
    .await?
    .map(|post| PostSummary { id: post.id, title: post.title });
```

<a name="cursor-pagination"></a>
### Cursor pagination

`paginate` and `simple_paginate` skip rows with an SQL `offset`. On page 500, the database reads and discards every row before it. And when a new post arrives while someone reads, every row shifts down one place, so the next page repeats the last post of the page before.

`cursor_paginate` avoids both problems. Each page carries a cursor that holds the ordered values of its last row, and the next page starts after that row. It returns a `CursorPaginator`:

```rust
let posts = Post::query()
    .order_by(Post::created_at.desc())
    .order_by(Post::id.desc())
    .cursor_paginate(15)
    .await?;
```

Comparing the generated SQL shows the difference. On page 500, `paginate` forces the database to scan and discard 7,485 rows:

```sql
SELECT * FROM posts ORDER BY created_at DESC, id DESC LIMIT 15 OFFSET 7485
```

By contrast, `cursor_paginate` queries directly for rows after the previous page's cursor, taking advantage of an index on the ordered columns. It fetches one extra row to determine whether another page exists:

```sql
SELECT * FROM posts
WHERE created_at < ? OR (created_at = ? AND id < ?)
ORDER BY created_at DESC, id DESC
LIMIT 16
```

We recommend cursor pagination for feeds, infinite scroll, and large tables. Because it provides only previous and next links, use `paginate` when your UI requires numbered page links.

Order by a combination of columns that uniquely identifies every row, such as a timestamp followed by the primary key. Model queries without an `order_by` default to ordering by their primary key. Ordered columns must be non-nullable, and `db::table` queries must select them so the paginator can construct the cursor from the final row. The incoming request carries the cursor in its `cursor` query parameter.

<a name="customizing-pagination-urls"></a>
### Customizing pagination URLs

By default, pagination URLs inherit the current request path and append only the `page` parameter, such as `https://example.com/users?page=2`. Other query parameters are omitted, so navigating to page 2 drops active search or sort filters. Call `with_query_string` to preserve the entire query string:

```rust
let users = User::query().order_by(User::name).paginate(15).await?.with_query_string();
```

To preserve only specific parameters, pass them to `appends`. It accepts key-value pairs such as `[("view", "grid")]` or a serializable struct such as your validated filters, omitting `None` fields. Marking the filter form [`lenient`](validation.md#lenient-input) ensures an invalid bookmark parameter such as `?sort=bogus` is ignored instead of redirecting away from the page:

```rust
use laravel::inertia::{self, Response, props};
use laravel::prelude::*;
use serde::Serialize;

#[laravel::form]
#[derive(Serialize)]
#[validate(anyone, lenient)]
pub struct Filters {
    #[validate(max_length = 100)]
    search: Option<String>,
    #[validate(one_of("name", "newest"))]
    sort: Option<String>,
}

pub async fn index(Valid(filters): Valid<Filters>) -> laravel::Result<Response> {
    let users = User::query()
        .filter(filters.search.as_ref().map(|term| User::name.like(format!("%{term}%"))))
        .order_by(User::name)
        .paginate(15)
        .await?
        .appends(&filters);

    inertia::render("Users/Index", props! { users })
}
```

To build page URLs from another path, such as `https://example.com/admin/users?page=2`, call `with_path`:

```rust
let users = User::query().order_by(User::name).paginate(15).await?.with_path("/admin/users");
```

<a name="multiple-paginators-per-page"></a>
### Multiple paginators per page

When rendering multiple paginated lists on the same page, assign each one a distinct query parameter with `page_name`, or `cursor_name` for cursor pagination, and call `with_query_string` so paginating one list preserves the other's position:

```rust
let users = User::query()
    .order_by(User::name)
    .paginate(15)
    .page_name("users")
    .await?
    .with_query_string();

let posts = Post::query()
    .order_by(Post::id.desc())
    .paginate(15)
    .page_name("posts")
    .await?
    .with_query_string();
```

<a name="fetching-a-specific-page"></a>
### Fetching a specific page

A paginator reads its page from the query string. When the page comes from somewhere else, such as a JSON body, pass it to `page`, or pass a cursor to `cursor`. Both take an `Option`, and `None` reads the request as usual:

```rust
use laravel::pagination::Paginator;
use laravel::prelude::*;
use serde::Deserialize;

#[derive(Deserialize)]
pub struct Search {
    page: Option<u64>,
}

pub async fn search(Json(search): Json<Search>) -> laravel::Result<Json<Paginator<User>>> {
    let users = User::query().order_by(User::id).paginate(15).page(search.page).await?;

    Ok(Json(users))
}
```

<a name="manually-creating-a-paginator"></a>
### Manually creating a paginator

Sometimes items come from a source outside the query builder, such as raw SQL or an external API. Fetch one page of items yourself, then construct a `Paginator` from the page's items, total count, page size, and current page. `pagination::current_page` reads the current page number from the request query string:

```rust
use laravel::db;
use laravel::pagination::{self, Paginator};
use laravel::prelude::*;

pub async fn index() -> laravel::Result<Json<Paginator<Subscriber>>> {
    let page = pagination::current_page();
    let offset = (page - 1) * 15;

    let subscribers = db::query!("SELECT id, email FROM subscribers ORDER BY id LIMIT 15 OFFSET {offset}")
        .select_as::<Subscriber>()
        .await?;

    let total = db::query!("SELECT COUNT(*) FROM subscribers").scalar::<i64>().await?.unwrap_or(0);

    Ok(Json(Paginator::new(subscribers, total as u64, 15, page)))
}
```

<a name="displaying-pagination-results"></a>
## Displaying pagination results

<a name="converting-results-to-json"></a>
### Converting results to JSON

Paginators implement `Serialize`, encoding items under `data` alongside pagination metadata and URLs. Return a paginator directly with `Json`; page 2 of `paginate(15)` serializes as follows:

```json
{
    "current_page": 2,
    "data": [{ "id": 16, "name": "Taylor" }],
    "first_page_url": "https://example.com/users?page=1",
    "from": 16,
    "last_page": 3,
    "last_page_url": "https://example.com/users?page=3",
    "links": [
        { "url": "https://example.com/users?page=1", "label": "&laquo; Previous", "page": 1, "active": false },
        { "url": "https://example.com/users?page=1", "label": "1", "page": 1, "active": false },
        { "url": "https://example.com/users?page=2", "label": "2", "page": 2, "active": true },
        { "url": "https://example.com/users?page=3", "label": "3", "page": 3, "active": false },
        { "url": "https://example.com/users?page=3", "label": "Next &raquo;", "page": 3, "active": false }
    ],
    "next_page_url": "https://example.com/users?page=3",
    "path": "https://example.com/users",
    "per_page": 15,
    "prev_page_url": "https://example.com/users?page=1",
    "to": 30,
    "total": 45
}
```

With many pages, `links` shows three pages on each side of the current page, and `...` for the pages it leaves out. `on_each_side(1)` shows one instead.

A simple paginator leaves out `last_page`, `last_page_url`, `links`, and `total`. A cursor paginator has `data`, `path`, `per_page`, `next_cursor`, `next_page_url`, `prev_cursor`, and `prev_page_url`.

<a name="rendering-links-with-inertia"></a>
### Rendering links with Inertia

Pass the paginator as a prop, such as `props! { users }`, and render its `links` with Inertia's `Link` component. The "Previous" and "Next" labels contain HTML entities, so render labels as HTML:

```tsx
import { Link } from '@inertiajs/react';

export default function Index({ users }) {
    return (
        <nav>
            {users.links.map((link, index) =>
                link.url ? (
                    <Link key={index} href={link.url} className={link.active ? 'font-bold' : ''} dangerouslySetInnerHTML={{ __html: link.label }} />
                ) : (
                    <span key={index} dangerouslySetInnerHTML={{ __html: link.label }} />
                ),
            )}
        </nav>
    );
}
```

<a name="infinite-scroll"></a>
### Infinite scroll

A feed often reads better as one long list that grows as the user scrolls than as numbered pages. Inertia's `<InfiniteScroll>` component loads the next page when the user nears the end of the list. Pass the paginator through `inertia::scroll_with`, which takes a callback that fetches the page:

```rust
use laravel::inertia::{self, Response, props};
use laravel::prelude::*;

pub async fn index() -> laravel::Result<Response> {
    inertia::render("Posts/Index", props! {
        posts => inertia::scroll_with(async || {
            Post::query().order_by(Post::id.desc()).cursor_paginate(15).await
        }),
        authors => inertia::lazy(async || User::query().order_by(User::name).get().await),
    })
}
```

To load the next page, the component requests only the `posts` prop. Because Inertia evaluates prop closures only for requested props, scroll requests execute the posts query while skipping the authors query.

`inertia::scroll(posts)` wraps an already-fetched paginator. Because eagerly evaluated props run before Inertia inspects which props were requested, prefer `scroll_with` whenever the page includes other props.

On the page, wrap the items in `<InfiniteScroll>`, and set `data` to the prop's name:

```tsx
import { InfiniteScroll } from '@inertiajs/react';

export default function Index({ posts }) {
    return (
        <InfiniteScroll data="posts">
            {posts.data.map((post) => (
                <article key={post.id}>{post.title}</article>
            ))}
        </InfiniteScroll>
    );
}
```

For manual loading, loading states, and table layouts, check out [Inertia's infinite scroll documentation](https://inertiajs.com/docs/v3/data-props/infinite-scroll).

<a name="rendering-links-in-views"></a>
### Rendering links in views

In a [view](views.md), pass the paginator as data, such as `data! { users }`. Then loop over its `links` with your own markup, and mark each label `safe` so the entities in "Previous" and "Next" render:

```html
<nav>
    {% for link in users.links %}
        {% if link.url %}
            <a href="{{ link.url }}" {% if link.active %}aria-current="page"{% endif %}>{{ link.label | safe }}</a>
        {% else %}
            <span>{{ link.label | safe }}</span>
        {% endif %}
    {% endfor %}
</nav>
```

<a name="paginator-methods"></a>
## Paginator methods

Every paginator has these methods:

| Method | Description |
| --- | --- |
| `items()`, `into_items()` | The items on the current page. |
| `per_page()` | The number of items per page. |
| `has_more_pages()` | Whether another page follows the current page. |
| `previous_page_url()`, `next_page_url()` | The URLs of the previous and next pages, or `None` at either end. |
| `map(f)` | Replace each item with what `f` returns. |
| `with_query_string()`, `appends(query)`, `with_path(path)` | Change the page URLs. |

Each kind of paginator adds a few of its own:

| Method | Paginators | Description |
| --- | --- | --- |
| `current_page()` | `Paginator`, `SimplePaginator` | The current page number, starting at 1. |
| `url(page)` | `Paginator`, `SimplePaginator` | The URL of a page. |
| `last_page()` | `Paginator` | The number of the last page. |
| `total()` | `Paginator` | The number of matching rows across all pages. |
| `on_each_side(count)` | `Paginator` | The number of page links on each side of the current page in `links`. |
| `previous_cursor()`, `next_cursor()` | `CursorPaginator` | The cursors of the previous and next pages, or `None` at either end. |
| `on_first_page()` | `CursorPaginator` | Whether the current page is the first page. |
