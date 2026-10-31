# Responses

- [Creating responses](#creating-responses)
    - [Strings and JSON](#strings-and-json)
    - [Created and no content](#created-and-no-content)
    - [Status codes and headers](#status-codes-and-headers)
    - [Cookies](#cookies)
    - [HTML](#html)
- [Redirects](#redirects)
    - [Redirecting to routes](#redirecting-to-routes)
    - [Redirecting to the intended page](#redirecting-to-the-intended-page)
    - [Redirecting back](#redirecting-back)
    - [Redirecting with flashed session data](#redirecting-with-flashed-session-data)
    - [Redirect status codes](#redirect-status-codes)
- [Files](#files)
    - [File downloads](#file-downloads)
    - [File responses](#file-responses)
    - [Downloads of generated content](#downloads-of-generated-content)
- [Streamed responses](#streamed-responses)
    - [Streamed JSON responses](#streamed-json-responses)
    - [Event streams](#event-streams)
- [Errors as responses](#errors-as-responses)
- [Responses of your own](#responses-of-your-own)

<a name="creating-responses"></a>
## Creating responses

<a name="strings-and-json"></a>
### Strings and JSON

Every handler returns a response, and Laravel Omega turns plain Rust values into HTTP responses for you, whether that's a string, JSON, a file download, or a live event stream. The most basic response is a string, which Laravel Omega sends as plain text:

```rust
route.get("/", async || "Hello World");
```

To return JSON, wrap any `Serialize` value in `Json`:

```rust
use laravel::http::Json;

pub async fn index(users: Inject<Users>) -> Json<Vec<User>> {
    Json(users.all().await)
}
```

If the value can't be serialized, such as a map whose keys aren't strings, the response is a reported `500`.

<a name="created-and-no-content"></a>
### Created and no content

`Created` sends its value as JSON with `201 Created`, and `NoContent` sends an empty `204 No Content`:

```rust
use laravel::http::{Created, NoContent};

pub async fn store(users: Inject<Users>, Valid(user): Valid<NewUser>) -> laravel::Result<Created<User>> {
    let user = users.create(user).await?;

    Ok(Created(user))
}

pub async fn destroy(users: Inject<Users>, Params(id): Params<u64>) -> laravel::Result<NoContent> {
    users.delete(id).await?;

    Ok(NoContent)
}
```

To give the new resource's URL, add a `Location` header:

```rust
use laravel::http::{Created, header};

let url = laravel::url::route(users::show, user.id)?;

Ok(Created(user).with_header(header::LOCATION, url))
```

<a name="status-codes-and-headers"></a>
### Status codes and headers

Anything that implements `IntoResponse` can be a response, including tuples that add a status code or headers to another response:

```rust
use laravel::http::{Json, StatusCode, header};

pub async fn import(request: Request) -> laravel::Result<(StatusCode, Json<Import>)> {
    let import = queue_import(request.parse()?).await?;

    Ok((StatusCode::ACCEPTED, Json(import)))
}

pub async fn feed() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "application/rss+xml")], render_feed())
}
```

You may also add headers with `with_header`, or several at once with `with_headers`. Every Laravel Omega response has these methods, and you may chain them with its other methods in any order:

```rust
view("reports.show", data! { report }).with_header("cache-control", "no-store")

Redirect::route(reports::index, ())
    .with_header("x-report-id", report.id.to_string())
    .with("status", "Report saved!")

inertia::render("Reports/Show", props! { report })?.with_headers([("x-report-id", "1"), ("x-report-version", "2")])
```

A header replaces any existing header of the same name, including defaults such as a file's `Content-Type`. Other responses, such as `Json`, strings, and tuples, get the same methods from `IntoResponse` in `laravel::prelude`, which turns them into a `laravel::http::Response`.

When a handler's branches return different kinds of responses, return `laravel::http::Response` and call `.into_response()` on each branch. `.into_response()` also accepts a `laravel::Result`, so a fallible branch such as `inertia::render(..)` needs no `?`. An error still renders through the error handler. `Response` has `with_header`, `with_headers`, `with_cookie`, `without_cookie`, `with_status`, and `with` to flash data to the session:

```rust
use laravel::http::Response;

pub async fn show(request: Request) -> Response {
    if request.expects_json() {
        return Json(report).into_response();
    }

    view("reports.show", data! { report }).into_response().with_status(StatusCode::ACCEPTED)
}
```

When the handler also uses `?`, return `laravel::Result<Response>` and wrap the branches in `Ok(..)`.

`Response` dereferences to the `http` crate's response, so `headers_mut()`, `status()`, and its other methods work too. `into_http()` returns that underlying response.

<a name="cookies"></a>
### Cookies

Attach cookies to a response with `with_cookie`, and delete them with `without_cookie`:

```rust
use laravel::http::{Redirect, Response};

let response = Response::new("Saved").with_cookie(("theme", "dark"));

let redirect = Redirect::to("/").without_cookie("remember");
```

Read incoming cookies with `request.cookie("theme")`. See [Cookies](cookies.md) for lifetimes, attributes, deletion scopes, and encryption.

<a name="html"></a>
### HTML

To send HTML, render a [view](views.md), which escapes every value for you:

```rust
use laravel::view::{data, view};

route.get("/about", async || { view("about", data! { company => "Laravel" }) });
```

To send markup you already have and trust, such as HTML rendered from Markdown, wrap it with `Html::raw`, which doesn't escape it:

```rust
use laravel::view::Html;

route.get("/terms", async || Html::raw(terms_html()));
```

Applications built on the default skeleton render most pages with [Inertia](inertia.md) instead.

<a name="redirects"></a>
## Redirects

Return a `Redirect` to send the user to another path or URL:

```rust
use laravel::http::Redirect;

route.get("/dashboard", async || Redirect::to("/home/dashboard"));
```

<a name="redirecting-to-routes"></a>
### Redirecting to routes

To redirect to one of your application's routes, name the route by [its handler](routing.md#routes-are-identified-by-their-handlers):

```rust
pub async fn store(request: Request) -> laravel::Result<Redirect> {
    let user = create_user(request.parse()?).await?;

    Ok(Redirect::route(users::show, user.id))
}
```

`Redirect::route` takes parameters the same way as [`laravel::url::route`](urls.md). If the URL can't be built, for example when a parameter is missing, the response is that error instead, as if you had returned it with `?`.

<a name="redirecting-to-the-intended-page"></a>
### Redirecting to the intended page

After a user logs in, `Redirect::intended` sends them to the page they tried to visit before [`Authenticate`](authentication.md#redirecting-guests) sent them to log in. If there isn't one, it redirects to the route you give it:

```rust
Ok(Redirect::intended(dashboard::show, ()))
```

<a name="redirecting-back"></a>
### Redirecting back

To send the user back to their previous location, such as when a submitted form is invalid, return `Redirect::back()`. It uses the request's `Referer` header. Without one, it falls back to the last page in the user's [session](session.md), then to your application's home page.

<a name="redirecting-with-flashed-session-data"></a>
### Redirecting with flashed session data

Use `with` to [flash data](session.md#flash-data) alongside a redirect, such as a message confirming that a form was saved:

```rust
pub async fn update(request: Request) -> laravel::Result<Redirect> {
    // Update the user's profile...

    Ok(Redirect::back().with("status", "Profile updated!"))
}
```

Flash data needs a session, so `with` works only for routes in the `web` middleware group. Elsewhere, Laravel Omega drops the data and logs a warning.

<a name="redirect-status-codes"></a>
### Redirect status codes

Redirects use `302 Found` by default. To use another status, pass a number or a `StatusCode`:

```rust
Redirect::to("/login").status(303);
Redirect::to("/new-home").permanent();       // 301
```

> [!NOTE]
> With [Inertia](inertia.md), a `302` redirect after a `PUT`, `PATCH`, or `DELETE` request becomes a `303` automatically, so the browser follows it with a `GET`.

<a name="files"></a>
## Files

<a name="file-downloads"></a>
### File downloads

To make the user's browser download a file, return `File::download` with the file's path. The download takes the file's name on disk unless you give it another name with `name`:

```rust
use laravel::http::File;

pub async fn report() -> File {
    File::download("storage/reports/q3.pdf").name("Q3 Report.pdf")
}
```

Laravel Omega sends non-ASCII names such as `Résumé.pdf` as they are, with a transliterated fallback, `Resume.pdf`, for older browsers.

<a name="file-responses"></a>
### File responses

To display a file, such as an image or a PDF, in the user's browser instead of downloading it, return `File::new`:

```rust
pub async fn invoice(Params(id): Params<u64>) -> File {
    File::new(format!("storage/invoices/{id}.pdf"))
}
```

Either way, the content type comes from the file's extension, and Laravel Omega handles conditional and range requests for you. If the file is missing, the response is a `404`. Relative paths resolve against your application's [base path](configuration.md#the-base-path), not the working directory.

If a file has no extension, give it a content type yourself. Call `delete_after_send` on a file made only for this response, such as a temporary export, and Laravel Omega deletes it once it's sent or the client disconnects. `HEAD`, `304`, and error responses don't delete the file, so it's still there for a later download:

```rust
File::new(path).content_type("image/png");

File::download(export_path).name("users.csv").delete_after_send();
```

> [!NOTE]
> Laravel Omega serves the files in your `public` directory without a route. `File` is for files your routes decide to serve, such as those behind authentication.

<a name="downloads-of-generated-content"></a>
### Downloads of generated content

For content your application generates, such as a PDF or an export, return a `Download`. Give it bytes, a string, any body, or a stream of chunks. Laravel Omega sends a stream's chunks as they're made, so a large export doesn't need to fit in memory:

```rust
use laravel::http::Download;
use laravel::stream::StreamExt;

pub async fn invoice(invoices: Inject<Invoices>, Params(id): Params<u64>) -> laravel::Result<Download> {
    let pdf = invoices.pdf(id).await?;

    Ok(Download::new(format!("Invoice {id}.pdf"), pdf))
}

pub async fn export(users: Inject<Users>) -> Download {
    Download::stream("users.csv", users.stream().map(|user| user.to_csv_line()))
}
```

The content type comes from the download's name unless you set one with `content_type`. Non-ASCII names work the same way as with `File::download`.

<a name="streamed-responses"></a>
## Streamed responses

A streamed response sends chunks as they're generated, which suits large exports and AI answers that arrive token by token. Return a `Streamed` with a stream of chunks:

```rust
use laravel::http::Streamed;

pub async fn tokens(model: Inject<Model>) -> Streamed {
    Streamed::new(model.complete("Write a haiku"))
}
```

When it's easier to produce chunks in a loop, use `channel`. Its producer starts when the handler returns the response. `send` fails once the client disconnects, so `?` stops the producer:

```rust
pub async fn answer(model: Inject<Model>) -> Streamed {
    Streamed::channel(async |sender| {
        let mut tokens = model.complete("Write a haiku");
        while let Some(token) = tokens.next().await {
            sender.send(token?).await?;
        }
        Ok(())
    })
}
```

Laravel Omega [reports](errors.md#reporting-errors) other producer errors and panics, and ends the response abruptly so the client can tell it was cut short. Streamed responses are `text/plain` unless you set a `content_type`, and they send `X-Accel-Buffering: no` to ask proxies not to buffer them. On the frontend, the `useStream` hook of `@laravel/stream-react` and `@laravel/stream-vue` reads them.

`laravel::stream` re-exports the stream utilities. Import `StreamExt` for methods such as `map`, `filter`, `then`, and `chain`, and use `stream::iter(..)` to make a stream from values you already have. The built-in middleware, including the `web` group's sessions, cookies, and Inertia, pass streams through without buffering. Streams run in the request's context, so helpers such as `view()` and `url()` work inside them, and Laravel Omega tags their logs with the request. If a stream [panics](errors.md#panics), Laravel Omega reports the panic and ends the response abruptly.

<a name="streamed-json-responses"></a>
### Streamed JSON responses

To send a large list as JSON without holding it all in memory, return a `JsonStream` with a stream of items. `key` wraps the list in an object:

```rust
use laravel::http::JsonStream;

pub async fn users(users: Inject<Users>) -> JsonStream {
    JsonStream::new(users.stream()).key("users")     // {"users":[{"name":"Taylor"},...]}
}
```

If an item fails to serialize, Laravel Omega reports the error and ends the response abruptly, so the client sees broken JSON instead of a list that looks complete.

<a name="event-streams"></a>
### Event streams

To push server-sent events, which the browser reads with its `EventSource` API, return an `EventStream` with a stream of events:

```rust
use laravel::http::sse::{Event, EventStream};
use laravel::stream::StreamExt;

pub async fn notifications(notifications: Inject<Notifications>) -> EventStream {
    EventStream::new(
        notifications
            .subscribe()
            .map(|notification| Event::new("notification", notification.message)),
    )
}
```

Each event has a name, which the page listens for, and data. The data may be text, `Html`, `Json`, or a view, which Laravel Omega renders as it sends the event:

```rust
Event::new("task-added", view("tasks.index", data! { task }).fragment("row"))
```

Data sent on its own, instead of as an `Event`, becomes an `update` event. The `useEventStream` hook of `@laravel/stream-react` and `@laravel/stream-vue` listens for `update` events:

```rust
EventStream::new(stream::iter(1..=3).map(|done| Json(json!({ "done": done }))))
```

`Event::message(..)` makes an unnamed event, which browsers call `message`. `id(..)` gives an event an ID, which a reconnecting browser sends back in the `Last-Event-ID` header so you can resume from there. If a view fails to render, Laravel Omega [reports](errors.md) the error, and the stream continues without that event.

While no events arrive, an event stream sends a comment every 15 seconds so proxies don't close the connection. Change the interval with `keep_alive(..)`. When the server [begins to stop](console.md#stopping-gracefully), the stream ends, and browsers reconnect to the new server on their own.

When its events run out, a stream sends an `update` event of `</stream>`, which tells the `@laravel/stream` hooks that the stream is finished. Use `end_with(..)` to send a different event, or `without_end_event()` to send none. Axum's own `Sse` works too, but it doesn't end when the server stops.

> [!NOTE]
> If you use a plain `EventSource`, close it when the end event arrives. Otherwise the browser reconnects, as it would after a dropped connection.

<a name="errors-as-responses"></a>
## Errors as responses

A handler that can fail returns `laravel::Result`. Your application's [error handler](errors.md) renders errors as responses:

```rust
pub async fn show(users: Inject<Users>, Params(id): Params<u64>) -> laravel::Result<Json<User>> {
    let user = users.find(id).await?.or_abort(404)?;

    Ok(Json(user))
}
```

<a name="responses-of-your-own"></a>
## Responses of your own

Any type can become a response by implementing `IntoResponse`, which keeps handlers short when several of them build similar responses:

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
