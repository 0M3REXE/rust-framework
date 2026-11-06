# Database: pagination

- [Introduction](#introduction)
- [Basic usage](#basic-usage)
    - [Paginating query results](#paginating-query-results)
    - [Paginating models](#paginating-models)
    - [Cursor pagination](#cursor-pagination)
    - [Customizing pagination URLs](#customizing-pagination-urls)
    - [Multiple paginators per page](#multiple-paginators-per-page)
    - [Manually creating a paginator](#manually-creating-a-paginator)
- [Displaying pagination results](#displaying-pagination-results)
    - [Converting results to JSON](#converting-results-to-json)
    - [Rendering links with Inertia](#rendering-links-with-inertia)
    - [Infinite scroll](#infinite-scroll)
    - [Rendering links in views](#rendering-links-in-views)
- [Paginator methods](#paginator-methods)

<a name="introduction"></a>
## Introduction

Few lists fit on one page. Laravel Rust paginates [query builder](queries.md) results and [models](models.md) for you. A paginator reads the current page from the request's `page` query parameter, fetches that page's rows, and builds the links to the other pages. You may return a paginator from an API, pass it to an Inertia page, or render it in a view.

<a name="basic-usage"></a>
## Basic usage

<a name="paginating-query-results"></a>
### Paginating query results

Call `paginate` with the number of rows per page. Order the query, so each row appears on exactly one page. This handler responds with 15 subscribers a page, as JSON:

```rust
use laravel::db;
use laravel::pagination::Paginator;
use laravel::prelude::*;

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

`paginate` counts the matching rows, so it knows the last page. When you only need "Previous" and "Next" links, `simple_paginate` skips the count and is faster on large tables. It returns a `SimplePaginator`:

```rust
let subscribers = db::table("subscribers").order_by("id").simple_paginate::<Subscriber>(15).await?;
```

<a name="paginating-models"></a>
### Paginating models

Model queries paginate the same way, without the type annotation. The examples on the rest of this page use this `Post` model:

```rust
use laravel::model::model;
use laravel::pagination::Paginator;
use laravel::prelude::*;
use laravel::time::Timestamp;

#[model]
#[derive(Clone, Debug, Serialize)]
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

A paginated model query loads the relations you name in [`with`](model-relationships.md), as `get` does. To send something other than the model, such as a smaller response struct, `map` each item:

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

`paginate` and `simple_paginate` skip rows with an SQL `offset`. A deep page makes the database read and discard every row before it, and a row inserted while someone reads shifts the pages, so a feed can show a row twice.

`cursor_paginate` avoids both. Each page carries a cursor that holds the ordered values of its last row, and the next page starts after that row. It returns a `CursorPaginator`:

```rust
let posts = Post::query()
    .order_by(Post::created_at.desc())
    .order_by(Post::id.desc())
    .cursor_paginate(15)
    .await?;
```

Use cursor pagination for feeds, infinite scroll, and large tables. It links only to the previous and next pages, and can't jump to a page number.

Order by columns that together hold a different value for each row, such as a timestamp followed by the key. A model query without an `order_by` pages by its key. The ordered columns can't be NULL, and a query from `db::table` must select them, because the cursor reads them from each row.

The cursor comes from the request's `cursor` query parameter. A missing or unreadable cursor gives the first page.

<a name="customizing-pagination-urls"></a>
### Customizing pagination URLs

Page URLs use the current request's URL and add the page, as in `https://example.com/users?page=2`. They leave out the request's other query parameters.

To keep the whole query string, such as a search and a sort order, call `with_query_string`:

```rust
let users = User::query().order_by(User::name).paginate(15).await?.with_query_string();
```

To keep only the parameters you read, pass them to `appends`. It takes key-value pairs or a struct, such as the filters you read from the request, and leaves out `None` values. Mark the filters [`lenient`](validation.md#lenient-input), so a bad value from an old bookmark, such as `?sort=bogus`, drops that filter instead of redirecting away from the list:

```rust
use laravel::inertia::{self, Response, props};
use laravel::prelude::*;
use laravel::validation::Valid;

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

`with_path("/admin/users")` builds the URLs from another path.

<a name="multiple-paginators-per-page"></a>
### Multiple paginators per page

To show two paginated lists on one page, give each its own query parameter with `page_name`, or `cursor_name` for cursor pagination. Keep the request's query string, so a link for one list doesn't reset the other:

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

<a name="manually-creating-a-paginator"></a>
### Manually creating a paginator

To fetch a page other than the request's, such as one from a JSON body, pass it to `page`, or pass a cursor to `cursor`. Both take an `Option`, and `None` reads the request:

```rust
use laravel::pagination::Paginator;
use laravel::prelude::*;

#[derive(Deserialize)]
pub struct Search {
    page: Option<u64>,
}

pub async fn search(Json(search): Json<Search>) -> laravel::Result<Json<Paginator<User>>> {
    let users = User::query().order_by(User::id).paginate(15).page(search.page).await?;

    Ok(Json(users))
}
```

To paginate items from another source, such as raw SQL or an external API, fetch one page yourself. Then build a `Paginator` from the page's items, the total count, the page size, and the current page. `pagination::current_page` reads the page from the request the same way `paginate` does:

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

A paginator serializes its items under `data`, beside its page numbers and URLs. Return it from a handler with `Json`. Page 2 of `paginate(15)` looks like this:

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

Inertia's `<InfiniteScroll>` component loads the next page as the user scrolls. Pass the paginator through `inertia::scroll_with`, which takes a callback that fetches the page:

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

To load the next page, the component asks the server for the `posts` prop alone. Inertia runs a prop's callback only when the response includes the prop, so the request runs the posts query and skips the authors query. If the callback fails, the response fails, unless you call `.rescue()` on the prop.

`inertia::scroll(posts)` takes a paginator you already fetched. The handler then runs every query on every scroll request, including the queries for props the response leaves out. Use it only when the page has no other props.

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

See [Inertia's infinite scroll docs](https://inertiajs.com/docs/v3/data-props/infinite-scroll) for manual loading, loading states, and tables.

<a name="rendering-links-in-views"></a>
### Rendering links in views

In a [view](views.md), pass the paginator as data, such as `data! { users }`. Then loop over its `links` and add your own classes:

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
