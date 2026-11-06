# Responses

- [Creating responses](#creating-responses)
    - [Strings and JSON](#strings-and-json)
    - [Created and no content](#created-and-no-content)
    - [Status codes and headers](#status-codes-and-headers)
    - [Cookies](#cookies)
    - [HTML](#html)
- [Redirects](#redirects)
    - [Redirecting to routes](#redirecting-to-routes)
    - [Redirecting back](#redirecting-back)
    - [Redirecting with flashed session data](#redirecting-with-flashed-session-data)
    - [Redirecting to the intended page](#redirecting-to-the-intended-page)
    - [Redirect status codes](#redirect-status-codes)
- [Files](#files)
    - [File downloads](#file-downloads)
    - [File responses](#file-responses)
    - [Downloads of generated content](#downloads-of-generated-content)
- [Streamed responses](#streamed-responses)
    - [Streamed JSON responses](#streamed-json-responses)
    - [Event streams](#event-streams)
- [Responses of your own](#responses-of-your-own)

<a name="creating-responses"></a>
## Creating responses

<a name="strings-and-json"></a>
### Strings and JSON

Every handler returns a response, and Laravel Rust turns plain Rust values into HTTP responses for you, whether that's a string, JSON, a file download, or a live event stream. The most basic response is a string, which Laravel Rust sends as plain text:

```rust
use laravel::prelude::*;

pub fn routes(route: &mut Router) {
    route.get("/", async || "Hello World");
}
```

To return JSON, wrap any `Serialize` value in `Json`:

```rust
use laravel::prelude::*;

use crate::models::User;

pub async fn index() -> laravel::Result<Json<Vec<User>>> {
    let users = User::all().await?;

    Ok(Json(users))
}
```

<a name="created-and-no-content"></a>
### Created and no content

APIs often answer a new resource with `201 Created`, and a deletion with `204 No Content`. `Created` sends its value as JSON with a `201`, and `NoContent` sends an empty `204`:

```rust
use laravel::http::{Created, NoContent};
use laravel::model::create;
use laravel::prelude::*;
use laravel::validation::Valid;

use crate::models::Post;

pub async fn store(Valid(input): Valid<NewPost>) -> laravel::Result<Created<Post>> {
    let post = create!(Post { ..input }).await?;

    Ok(Created(post))
}

pub async fn destroy(post: Post) -> laravel::Result<NoContent> {
    post.delete().await?;

    Ok(NoContent)
}
```

`NewPost` is the post's [fill struct](models.md#fill-structs), and `destroy` takes the post that the route names.

To give the new resource's URL, add a `Location` header. Adding a header turns the `Created` into a `Response`:

```rust
use laravel::http::{Created, header};
use laravel::prelude::*;
use laravel::url;

pub async fn store(Valid(input): Valid<NewPost>) -> laravel::Result<Response> {
    let post = create!(Post { ..input }).await?;

    let location = url::route(posts::show, &post)?;

    Ok(Created(post).with_header(header::LOCATION, location))
}
```

<a name="status-codes-and-headers"></a>
### Status codes and headers

To add a status code or headers to another response, return a tuple:

```rust
use laravel::http::header;
use laravel::prelude::*;

pub async fn export() -> (StatusCode, &'static str) {
    // Queue the export...

    (StatusCode::ACCEPTED, "Your export is being prepared.")
}

pub async fn feed() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "application/rss+xml")], view("feed", data! {}))
}
```

Every response also has `with_header`, and `with_headers` for several at once. A header replaces any header of the same name, including defaults such as a file's `Content-Type`:

```rust
pub async fn show() -> impl IntoResponse {
    view("reports.show", data! {}).with_header("cache-control", "no-store")
}
```

When a handler's branches return different kinds of responses, return `Response`, and call `.into_response()` on each branch. `Response` has `with_status` for its status:

```rust
use laravel::prelude::*;

pub async fn show(request: Request) -> Response {
    let report = json!({ "title": "Q3 Sales", "total": 1_200 });

    if request.expects_json() {
        return Json(report).into_response();
    }

    view("reports.show", data! { report }).into_response()
}
```

When the handler also uses `?`, return `laravel::Result<Response>`, and wrap the branches in `Ok(..)`.

<a name="cookies"></a>
### Cookies

Attach cookies to a response with `with_cookie`, and delete them with `without_cookie`:

```rust
use laravel::prelude::*;

pub async fn update_theme() -> Redirect {
    Redirect::back().with_cookie(("theme", "dark"))
}

pub async fn forget_theme() -> Redirect {
    Redirect::back().without_cookie("theme")
}
```

See [Cookies](cookies.md) for lifetimes, attributes, and encryption.

<a name="html"></a>
### HTML

To send HTML, render a [view](views.md), which escapes every value for you:

```rust
use laravel::prelude::*;
use laravel::view::View;

pub async fn about() -> View {
    view("about", data! { company => "Laravel" })
}
```

To send markup you already have and trust, such as a page your build step renders from Markdown, wrap it with `Html::raw`, which doesn't escape it:

```rust
use laravel::view::Html;

pub async fn terms() -> Html {
    Html::raw(include_str!("../../../resources/terms.html"))
}
```

Applications built on the skeleton render most pages with [Inertia](inertia.md) instead.

<a name="redirects"></a>
## Redirects

Return a `Redirect` to send the user to another path or URL:

```rust
use laravel::prelude::*;

pub async fn dashboard() -> Redirect {
    Redirect::to("/home/dashboard")
}
```

<a name="redirecting-to-routes"></a>
### Redirecting to routes

To redirect to one of your application's routes, name the route by [its handler](routing.md#routes-are-identified-by-their-handlers). `Redirect::route` takes parameters the same way as [`url::route`](urls.md):

```rust
use laravel::model::create;
use laravel::prelude::*;
use laravel::validation::Valid;

use crate::models::Post;

pub async fn store(Valid(input): Valid<NewPost>) -> laravel::Result<Redirect> {
    let post = create!(Post { ..input }).await?;

    Ok(Redirect::route(posts::show, &post))
}
```

<a name="redirecting-back"></a>
### Redirecting back

To send the user back to the page they came from, such as the form they submitted, return `Redirect::back()`.

<a name="redirecting-with-flashed-session-data"></a>
### Redirecting with flashed session data

Use `with` to [flash data](session.md#flash-data) to the session along with a redirect, such as a message confirming that a form was saved. The next page reads it once:

```rust
use laravel::prelude::*;

pub async fn update(request: Request) -> laravel::Result<Redirect> {
    // Update the user's profile...

    Ok(Redirect::back().with("status", "Profile updated!"))
}
```

Flash data needs a session, so `with` works only on routes in the `web` middleware group.

<a name="redirecting-to-the-intended-page"></a>
### Redirecting to the intended page

After a user logs in, `Redirect::intended` sends them to the page they tried to visit before [`Authenticate`](authentication.md#redirecting-guests) sent them to log in. If there isn't one, it redirects to the route you give it:

```rust
Ok(Redirect::intended(dashboard::show, ()))
```

<a name="redirect-status-codes"></a>
### Redirect status codes

Redirects use `302 Found` by default. To use another status, pass a number or a `StatusCode` to `status`, or call `permanent` for a `301`:

```rust
Redirect::to("/login").status(303);
Redirect::to("/new-home").permanent();
```

<a name="files"></a>
## Files

<a name="file-downloads"></a>
### File downloads

To make the user's browser download a file, return `File::download` with the file's path. The download takes the file's name on disk, unless you give it another name with `name`:

```rust
use laravel::http::File;

pub async fn report() -> File {
    File::download("storage/reports/q3.pdf").name("Q3 Report.pdf")
}
```

<a name="file-responses"></a>
### File responses

To display a file, such as an image or a PDF, in the user's browser instead of downloading it, return `File::new`:

```rust
use laravel::http::File;
use laravel::prelude::*;

pub async fn invoice(Params(id): Params<u64>) -> File {
    File::new(format!("storage/invoices/{id}.pdf"))
}
```

Either way, the content type comes from the file's extension, and browsers may cache the file and resume a download. A missing file is a `404`. Relative paths resolve against your application's [base path](configuration.md#the-base-path), not the working directory.

If a file has no extension, give it a content type with `content_type`. For a file made only for this response, such as a temporary export, call `delete_after_send`, and Laravel Rust deletes it once it's sent:

```rust
File::new(path).content_type("image/png");

File::download(export_path).name("users.csv").delete_after_send();
```

> [!NOTE]
> Laravel Rust serves the files in your `public` directory without a route. `File` is for files your routes decide to serve, such as those behind authentication.

<a name="downloads-of-generated-content"></a>
### Downloads of generated content

For content your application generates, such as a PDF or a CSV export, return a `Download` with a name and the content. The content type comes from the name:

```rust
use laravel::http::Download;

pub async fn export() -> Download {
    let csv = "name,email\nTaylor,taylor@example.com\n";

    Download::new("users.csv", csv)
}
```

For a large export, pass `Download::stream` a stream of chunks. Laravel Rust sends each chunk as it's made, so the whole file never needs to fit in memory.

<a name="streamed-responses"></a>
## Streamed responses

A streamed response sends chunks as they're made, which suits large exports and AI answers that arrive token by token. The simplest way to stream is `Streamed::channel`. Its producer starts once the handler returns, and sends chunks with `sender.send`:

```rust
use laravel::http::Streamed;

pub async fn deploy() -> Streamed {
    Streamed::channel(async |sender| {
        for step in ["Building", "Migrating", "Done"] {
            // Run the step...

            sender.send(format!("{step}\n")).await?;
        }

        Ok(())
    })
}
```

`send` fails once the client disconnects, so `?` stops the producer. Laravel Rust [reports](errors.md#reporting-errors) any other error the producer returns, and ends the response abruptly, so the client can tell it was cut short. On the frontend, the `useStream` hook of `@laravel/stream-react` and `@laravel/stream-vue` reads streamed responses.

If you already have a stream of chunks, return `Streamed::new(chunks)` instead. `laravel::stream` re-exports the stream utilities: import `StreamExt` for methods such as `map` and `filter`, and use `stream::iter(..)` to make a stream from values you already have.

Streamed responses are `text/plain` unless you set a `content_type`.

<a name="streamed-json-responses"></a>
### Streamed JSON responses

To send a large list as JSON without holding it all in memory, return a `JsonStream` with a stream of items. `key` wraps the list in an object:

```rust
use laravel::http::JsonStream;
use laravel::stream::{self, StreamExt};

pub async fn numbers() -> JsonStream {
    let numbers = stream::iter(1..=10_000).map(|n| json!({ "n": n }));

    JsonStream::new(numbers).key("numbers") // {"numbers":[{"n":1},{"n":2},...]}
}
```

<a name="event-streams"></a>
### Event streams

To push server-sent events to a page, which the browser reads with its `EventSource` API, return an `EventStream` with a stream of events. Each event has a name, which the page listens for, and data. The data may be text, `Html`, `Json`, or a view, which Laravel Rust renders as it sends the event:

```rust
use laravel::http::sse::{Event, EventStream};
use laravel::prelude::*;
use laravel::stream::{self, StreamExt};

pub async fn tasks() -> EventStream {
    let tasks = stream::iter(["Write the docs", "Ship it"]);

    EventStream::new(tasks.map(|task| Event::new("task-added", view("tasks.index", data! { task }).fragment("row"))))
}
```

Data sent on its own, instead of as an `Event`, becomes an `update` event, which the `useEventStream` hook of `@laravel/stream-react` and `@laravel/stream-vue` listens for:

```rust
EventStream::new(stream::iter(1..=3).map(|done| Json(json!({ "done": done }))))
```

When its events run out, a stream sends an `update` event of `</stream>`, which tells the `@laravel/stream` hooks that it's finished. Use `end_with(..)` to send a different event, or `without_end_event()` to send none. While no events arrive, the stream sends a comment every 15 seconds, so proxies don't close the connection.

> [!NOTE]
> If you use a plain `EventSource`, close it when the end event arrives. Otherwise, the browser reconnects, as it would after a dropped connection.

<a name="responses-of-your-own"></a>
## Responses of your own

Any type may become a response by implementing `IntoResponse`, which keeps handlers short when several of them build similar responses:

```rust
use laravel::http::{IntoResponse, Json, Response, StatusCode};

pub struct Accepted<T>(pub T);

impl<T: Serialize> IntoResponse for Accepted<T> {
    fn into_response(self) -> Response {
        (StatusCode::ACCEPTED, Json(self.0)).into_response()
    }
}
```

The type then has `with_header`, `with_cookie`, and the other response methods too.
