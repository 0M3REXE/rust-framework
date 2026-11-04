# Database: pagination

- [Introduction](#introduction)
- [Paginating query results](#paginating-query-results)
    - [Paginating models](#paginating-models)
    - [Simple pagination](#simple-pagination)
    - [Cursor pagination](#cursor-pagination)
    - [Choosing the page](#choosing-the-page)
- [Page URLs](#page-urls)
- [Displaying pagination results](#displaying-pagination-results)
    - [The JSON shape](#the-json-shape)
    - [Rendering links with Inertia](#rendering-links-with-inertia)
    - [Infinite scroll](#infinite-scroll)
    - [Rendering links in views](#rendering-links-in-views)
- [Paginating other items](#paginating-other-items)

<a name="introduction"></a>
## Introduction

Pagination splits a long list of rows into pages. Laravel Omega reads the page from the request's `page` query parameter, fetches that page's rows, and returns a paginator. A paginator serializes to JSON with its items under `data`, beside its page numbers and page URLs. Return it from a handler, pass it to an Inertia page, or give it to a view.

<a name="paginating-query-results"></a>
## Paginating query results

To paginate a [query](queries.md), call `paginate` with the number of rows per page and await it. Give the query an `order_by`, so each row appears on exactly one page:

```rust
use laravel::db;
use laravel::pagination::Paginator;

#[derive(db::FromRow, Serialize)]
struct User {
    id: i64,
    name: String,
}

async fn index() -> laravel::Result<Json<Paginator<User>>> {
    let users = db::table("users").order_by("name").paginate::<User>(15).await?;

    Ok(Json(users))
}
```

`paginate` runs two queries. The first counts the rows that the query matches, without its own `limit` and `offset`. The second fetches the page's rows. When no row matches, only the count runs. A page size of 0 becomes 1.

The result is a `laravel::pagination::Paginator<User>`. Read it with these methods:

| Method | Returns |
| --- | --- |
| `items()`, `into_items()` | The rows on this page |
| `current_page()`, `last_page()` | The page numbers, starting at 1. With no rows, the last page is 1 |
| `per_page()`, `total()` | The page size, and the number of matching rows across all pages |
| `has_more_pages()` | Whether a page follows this one |
| `url(page)`, `previous_page_url()`, `next_page_url()` | Page URLs. The previous and next URLs are `None` on the first and last pages |

`map` turns each item into another type, such as a response struct, and keeps the page numbers:

```rust
let users = db::table("users").order_by("name").paginate::<User>(15).await?.map(UserSummary::from);
```

<a name="paginating-models"></a>
### Paginating models

A [model query](models.md) has the same methods and returns models. It loads the relations named in `with` into the page's models:

```rust
async fn index() -> laravel::Result<Response> {
    let posts = Post::query()
        .with(Post::user)
        .order_by(Post::published_at.desc())
        .paginate(15)
        .await?;

    inertia::render("Posts/Index", props! { posts })
}
```

<a name="simple-pagination"></a>
### Simple pagination

`paginate` counts every matching row so it can link to the last page. On a large table the count is slow. `simple_paginate` skips the count and fetches one row more than the page holds, to learn whether another page follows. Use it for "previous" and "next" links and "load more" lists:

```rust
let users = db::table("users").order_by("id").simple_paginate::<User>(15).await?;
```

It returns a `SimplePaginator`, which has the same methods as `Paginator` except `last_page` and `total`.

<a name="cursor-pagination"></a>
### Cursor pagination

`cursor_paginate` pages by position in the order instead of by page number. A page's cursor holds the ordered columns' values of its last row, and the next page starts after that row. The database doesn't count or skip rows, so with an index on the ordered columns, a page deep in a large table costs about as much as the first. Rows inserted while a reader pages through the results don't shift the pages, so a feed doesn't show a row twice:

```rust
let posts = Post::query()
    .with(Post::user)
    .order_by(Post::created_at.desc())
    .order_by(Post::id.desc())
    .cursor_paginate(15)
    .await?;
```

Order the query by columns that together hold a different value for each row, such as a timestamp and then the key. A model query with no `order_by` pages by its key. A cursor can't place a row whose ordered column is NULL, so ordering a model query by a column of an `Option` type fails before any query runs, whether or not a row holds NULL.

A query from `db::table` pages by its `order_by`. Select the ordered columns, because the cursor reads them from each row. An ordered column may be a select alias, and a grouped query may order by an aggregate's alias:

```rust
let posts = db::table("posts")
    .select(["id", "title", "created_at"])
    .order_by(col("created_at").desc())
    .order_by(col("id").desc())
    .cursor_paginate::<PostSummary>(15)
    .await?;
```

A `db::table` query has no column types, so Laravel Omega can't check its ordering before the query runs. Instead, `cursor_paginate` fails when a fetched row holds NULL in an ordered column, so it doesn't skip rows silently. It catches only the rows that a page fetches. When NULLs sort after every other value, the pages can end before reaching them, and those rows never appear. Order by columns that can't be NULL.

The cursor comes from the request's `cursor` query parameter. A missing or malformed cursor, or a cursor from another ordering, gives the first page. `.cursor_name(..)` reads another parameter. `.cursor(..)` takes a cursor that you pass, such as one from a JSON body.

A `CursorPaginator` links only to the previous and next pages. It has `previous_cursor()`, `next_cursor()`, `on_first_page()`, and `has_more_pages()`, but no page numbers or total. `cursor_paginate` fails when a `db::table` query has no ordering, and when any query orders by an expression that isn't a column or an alias, or has a `union`.

<a name="choosing-the-page"></a>
### Choosing the page

The page comes from the current request's `page` query parameter. A missing page, or one that isn't a whole number of at least 1, such as `0` or `two`, gives page 1. A page past the last page has no rows.

To show two paginated lists on one page, read each list's page from its own parameter with `page_name`. Page URLs use that parameter too:

```rust
let users = db::table("users").order_by("name").paginate::<User>(15).page_name("users").await?;
let teams = db::table("teams").order_by("name").paginate::<Team>(15).page_name("teams").await?;
```

To choose the page yourself, such as from a JSON body, pass it to `page`:

```rust
let users = db::table("users").order_by("name").paginate::<User>(15).page(input.page).await?;
```

<a name="page-urls"></a>
## Page URLs

Page URLs start from the current request's URL, without its query string, and add the page, as in `https://example.com/users?page=2`. Outside a request, they start from the application's URL.

A page URL leaves out the request's other query parameters. To keep them, such as a search term or a sort order, call `with_query_string`. To add parameters of your own, call `appends`:

```rust
let users = db::table("users")
    .filter(search.map(|term| col("name").like(format!("%{term}%"))))
    .order_by("name")
    .paginate::<User>(15)
    .await?
    .with_query_string()
    .appends("view", "grid");
```

`with_path` builds the URLs from another URL or path, such as `/admin/users`.

<a name="displaying-pagination-results"></a>
## Displaying pagination results

<a name="the-json-shape"></a>
### The JSON shape

A `Paginator` serializes like this, for page 2 of 3 with 15 rows per page:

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

`from` and `to` are the positions of the page's first and last rows, or `null` on an empty page. The previous and next entries of `links` have a `null` URL on the first and last pages.

With many pages, `links` lists the first two pages, the last two pages, and three pages on each side of the current page. An entry with the label `...` and a `null` URL stands for the pages left out. `on_each_side(1)` shows one page on each side instead.

A `SimplePaginator` serializes without `last_page`, `last_page_url`, `links`, and `total`, and adds `current_page_url`.

A `CursorPaginator` serializes `data`, `path`, `per_page`, `next_cursor`, `next_page_url`, `prev_cursor`, and `prev_page_url`. Treat a cursor as opaque text, and pass it back unchanged.

<a name="rendering-links-with-inertia"></a>
### Rendering links with Inertia

Pass the paginator as a prop, and render its `links` with Inertia's `Link` component. The previous and next labels contain HTML entities, so render labels as HTML:

```tsx
import { Link } from '@inertiajs/react';

export default function Index({ posts }) {
    return (
        <nav>
            {posts.links.map((link, index) =>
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

Every paginator works with Inertia's `<InfiniteScroll>` component. Wrap the paginator in `inertia::scroll`, which tells the client which pages come before and after:

```rust
async fn index() -> laravel::Result<Response> {
    let posts = Post::query().order_by(Post::id.desc()).simple_paginate(15).await?;

    inertia::render("Posts/Index", props! { posts => inertia::scroll(posts) })
}
```

On the page, wrap the items in `<InfiniteScroll>` and set `data` to the prop's name. When the user scrolls near either end, the component loads the adjacent page and adds its items to `posts.data`:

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

In a [view](views.md), loop over `links` and add your own classes:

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

<a name="paginating-other-items"></a>
## Paginating other items

To paginate rows from [raw SQL](database.md#raw-queries) or items from another source, fetch one page yourself and build a paginator with `Paginator::new(items, total, per_page, current_page)`. Its URLs start from the current request's URL:

```rust
use laravel::pagination::Paginator;

let users = Paginator::new(page_of_users, total_users, 15, page);
```
