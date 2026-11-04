# HTTP client

- [Introduction](#introduction)
- [Making requests](#making-requests)
    - [Responses](#responses)
    - [Request data](#request-data)
    - [Attaching files](#attaching-files)
    - [Headers](#headers)
    - [Authentication](#authentication)
    - [Base URLs and reusable requests](#base-urls-and-reusable-requests)
    - [URL parameters](#url-parameters)
    - [Timeouts](#timeouts)
    - [Retries](#retries)
    - [Error handling](#error-handling)
- [Concurrent requests](#concurrent-requests)
- [Streaming responses](#streaming-responses)
    - [Server-sent events](#server-sent-events)
- [Configuring the client](#configuring-the-client)
    - [Transport options](#transport-options)
    - [Dedicated clients](#dedicated-clients)
- [Logging](#logging)
- [Testing](#testing)
    - [Faking responses](#faking-responses)
    - [Response sequences](#response-sequences)
    - [Fake callbacks](#fake-callbacks)
    - [Faking streamed responses](#faking-streamed-responses)
    - [Inspecting requests](#inspecting-requests)
    - [Stray requests](#stray-requests)

<a name="introduction"></a>
## Introduction

Most applications talk to other services: fetching a GitHub profile, charging a card, or posting to a webhook. Laravel Rust's HTTP client makes each of these a line or two. It comes with sensible timeouts, retries, and error handling, and your tests can fake every response so they never touch the network.

The client lives in `laravel::http::client` and is built on [reqwest](https://docs.rs/reqwest).

<a name="making-requests"></a>
## Making requests

To make a request, start it with `get`, `post`, `put`, `patch`, `delete`, or `head`, chain any options, and await it:

```rust
use laravel::http::client;

let response = client::get("https://example.com/users").await?;
```

Awaiting sends the request and reads the whole response. You get the response back whatever its status, so a `404` isn't an error. The `?` fails only when the request couldn't be sent or never got a response. [Error handling](#error-handling) shows how to treat a failed status as an error.

You may send requests anywhere your application's code runs, such as handlers, commands, jobs, and listeners. To send one from a task you start yourself, start it with [`laravel::task::spawn`](tasks.md#spawned-tasks) rather than `tokio::spawn`.

<a name="responses"></a>
### Responses

A `Response` has these methods for inspecting it:

```rust
response.status() : StatusCode;     // compares with numbers: response.status() == 404
response.successful() : bool;       // 2xx
response.redirect() : bool;         // 3xx
response.failed() : bool;           // 4xx or 5xx
response.client_error() : bool;     // 4xx
response.server_error() : bool;     // 5xx
response.header("x-name") : Option<&str>;
response.headers() : &HeaderMap;
response.url() : &str;              // after any redirects
response.bytes() : &Bytes;
response.text() : Cow<str>;
response.json::<T>() : Result<T, Error>;
```

The client has already read the body, so `json` and `text` don't need an `.await`. You may decode JSON into your own types, or into a `serde_json::Value`:

```rust
use laravel::http::client;

#[derive(Deserialize)]
pub struct GitHubUser {
    pub login: String,
    pub name: String,
}

let user: GitHubUser = client::get("https://api.github.com/users/taylorotwell").await?.json()?;

let user: serde_json::Value = client::get("https://api.github.com/users/taylorotwell").await?.json()?;
let name = &user["name"];
```

<a name="request-data"></a>
### Request data

To send a JSON body, use `json`, which takes anything Serde can serialize:

```rust
use laravel::http::client;

client::post("https://example.com/users")
    .json(json!({ "name": "Steve", "role": "Network Administrator" }))
    .await?;
```

To add query parameters, pass `query` a list of pairs, or a struct that derives `Serialize`. A struct's `None` fields are left out:

```rust
client::get("https://example.com/users")
    .query([("name", "Taylor"), ("role", "admin")])
    .await?;

#[derive(Serialize)]
struct Search {
    q: String,
    page: u32,
    sort: Option<String>,
}

client::get("https://example.com/search")
    .query(Search { q: "laravel".into(), page: 2, sort: None })
    .await?;
```

Every pair in a Rust list has the same type, so `("page", 2)` can't share a list with `("name", "Taylor")`. Call `query` again instead, which adds to the parameters: `.query([("name", "Taylor")]).query([("page", 2)])`.

To send a form instead, use `form`, which takes the same pairs and structs. For a raw body of any content type, use `body`. To send a file from disk without reading it into memory, use `body_file`:

```rust
client::post("https://example.com/users")
    .form([("name", "Sara"), ("role", "Privacy Consultant")])
    .await?;

client::put("https://example.com/notes/1").body("Remember the milk.", "text/plain").await?;

client::put("https://example.com/backups/latest")
    .body_file("storage/app/backup.zip", "application/zip")
    .await?;
```

<a name="attaching-files"></a>
### Attaching files

To upload files as a multipart form, give `attach` the form field's name and an `Attachment`. The client sends any `form` fields alongside the files:

```rust
use laravel::http::client::{self, Attachment};

client::post("https://example.com/reports")
    .attach("report", Attachment::from_path("storage/app/reports/q3.pdf"))
    .form([("quarter", "Q3")])
    .await?;
```

`Attachment::from_path` streams a file from disk, and a relative path resolves against your application's base path. `Attachment::from_data(bytes, "avatar.png")` sends contents you have in memory, with the file name to send. The client guesses each file's content type from its name. To send another name or content type, use `named` and `mime`:

```rust
Attachment::from_path("storage/app/exports/1234.tmp").named("export.csv").mime("text/csv")
```

To forward a file that a user uploaded, attach it as it is. This handler passes an uploaded photo on to a storage service:

```rust
use laravel::http::client;
use laravel::prelude::*;

pub async fn store(request: Request) -> laravel::Result<Redirect> {
    let photo = request.file("photo").or_abort(422)?;

    client::post("https://storage.example.com/photos").attach("photo", photo).await?;

    Ok(Redirect::back())
}
```

Send the file while you handle the request it came with, not in background work, because Laravel Rust [deletes uploads](requests.md#keeping-uploaded-files) once that request is done.

<a name="headers"></a>
### Headers

Add a header with `header`, or several at once with `headers`. Each header replaces any header with the same name:

```rust
use laravel::http::client;

client::post("https://example.com/users")
    .headers([("x-first", "foo"), ("x-second", "bar")])
    .header("x-third", "baz")
    .json(json!({ "name": "Taylor" }))
    .await?;
```

To say what content type you expect back, use `accept`, or `accept_json` for JSON:

```rust
client::get("https://example.com/users").accept_json().await?;
```

<a name="authentication"></a>
### Authentication

Keep API keys in [your own config section](configuration.md#your-own-config-sections), such as a `Services` section with a `github_token` field read from `GITHUB_TOKEN`. To send a bearer token, use `token`. For HTTP basic authentication, use `basic_auth`:

```rust
use laravel::config::Section;
use laravel::http::client;

pub async fn show(services: Section<Services>) -> laravel::Result<String> {
    let response = client::get("https://api.github.com/user").token(&services.github_token).await?;

    Ok(response.text().into_owned())
}
```

```rust
client::get("https://example.com/user")
    .basic_auth("taylor@laravel.com", "secret")
    .await?;
```

<a name="base-urls-and-reusable-requests"></a>
### Base URLs and reusable requests

When you call the same API from several places, configure it once. A request without a URL is a template: set its base URL, token, and other options, then start each request from it with a verb. Relative URLs resolve against the base URL:

```rust
use laravel::config::Section;
use laravel::http::client::{self, PendingRequest};

fn github(services: &Services) -> PendingRequest {
    client::base_url("https://api.github.com")
        .token(&services.github_token)
        .accept_json()
        .ensure_successful()
}

pub async fn show(services: Section<Services>) -> laravel::Result<Json<serde_json::Value>> {
    let github = github(&services);

    let user: serde_json::Value = github.get("/user").await?.json()?;
    let repositories: serde_json::Value = github.get("/user/repos").query([("per_page", 100)]).await?.json()?;

    Ok(Json(json!({ "user": user, "repositories": repositories })))
}
```

To give an API its own methods, keep a template in one of your [services](container.md). `client::fake()` still catches the template's requests in your [tests](#testing).

<a name="url-parameters"></a>
### URL parameters

Don't build a URL from user input with `format!`, because a value such as `../admin` changes the path you request. Write `{name}` placeholders in the URL, and give their values to `url_parameters`. The client encodes each value as a single path segment:

```rust
use laravel::http::client;

client::get("https://api.github.com/repos/{owner}/{repo}")
    .url_parameters([("owner", "laravel"), ("repo", "framework")])
    .await?;
```

`url_parameters` takes pairs or a struct, as `query` does. To insert a value without encoding it, such as a whole base URL, write `{+name}`.

<a name="timeouts"></a>
### Timeouts

By default, a request waits up to 30 seconds for its whole response, and up to 10 seconds to connect. To change a request's limit, use `timeout`:

```rust
use laravel::http::client;
use laravel::prelude::*;

client::get("https://example.com").timeout(3.seconds()).await?;
```

A request that times out returns an `Error::Connection`, whose `is_timeout()` method returns `true`. To change the defaults for every request, [configure the client](#configuring-the-client).

<a name="retries"></a>
### Retries

To try a request again when it can't connect, or when it gets a status outside `2xx`, use `retry`. Give it the number of attempts to make, and how long to wait between them:

```rust
use laravel::http::client::{self, Backoff};
use laravel::prelude::*;

client::post("https://example.com/webhooks")
    .json(json!({ "event": "order.shipped" }))
    .retry(3, 100.milliseconds())
    .await?;

client::get("https://example.com")
    .retry(5, Backoff::exponential(100.milliseconds())) // 100ms, 200ms, 400ms, 800ms
    .await?;
```

When every attempt fails, the request returns the last attempt's error.

> [!WARNING]
> A retry sends the same request again. Retry only requests that are safe to repeat, such as a payment with an idempotency key.

To choose which failures to retry, use `retry_when`. It receives the failed attempt's error and the attempt's number, counting from 1:

```rust
use laravel::http::client::{self, Error};

client::get("https://example.com")
    .retry(3, 100.milliseconds())
    .retry_when(|error, _attempt| matches!(error, Error::Connection(_)))
    .await?;
```

<a name="error-handling"></a>
### Error handling

A `4xx` or `5xx` response isn't an error by itself. To treat one as an error, call `ensure_successful` on the request. Awaiting it then returns an `Error::Status` for any status outside `2xx`:

```rust
use laravel::http::client;

let user: serde_json::Value = client::get("https://api.github.com/users/taylorotwell")
    .ensure_successful()
    .await?
    .json()?;
```

You may also call `ensure_successful()?` on a response you already have. The client's `Error` tells you why a request failed:

| Variant | When |
| --- | --- |
| `Error::Connection` | No response arrived: the host couldn't be reached, TLS failed, or the request timed out |
| `Error::Status` | The status was outside `2xx`, with `ensure_successful` or `retry`. `error.response()` returns the response |
| `Error::Decode` | `json` couldn't decode the body as the type you asked for |
| `Error::Invalid` | The request couldn't be sent, such as for an invalid URL or header |

To handle particular failures, match on the error:

```rust
use laravel::http::client::{self, Error};

match client::get("https://api.github.com/users/taylorotwell").ensure_successful().await {
    Ok(response) => {
        // ...
    }
    Err(Error::Connection(error)) if error.is_timeout() => {
        // ...
    }
    Err(Error::Status(response)) if response.status() == 404 => {
        // ...
    }
    Err(error) => return Err(error.into()),
}
```

With `?`, the error converts into a `laravel::Error`. When one reaches a handler, Laravel Rust [reports](errors.md) it and responds with a `500`. The report names the URL and the start of the body:

```text
the HTTP request to https://api.example.com/users returned 404 Not Found: {"message":"Not found"}
```

<a name="concurrent-requests"></a>
## Concurrent requests

Sometimes you need several responses that don't depend on each other. Requests are futures, so you may send them at once with [`task::try_join!`](tasks.md#concurrent-operations). Call `send()` to get each request's future:

```rust
use laravel::http::client;
use laravel::task;

let (laravel, rust) = task::try_join!(
    client::get("https://api.github.com/repos/laravel/framework").send(),
    client::get("https://api.github.com/repos/rust-lang/rust").send(),
)?;
```

To send many requests with a limit on how many run at once, turn them into a stream and use `buffered`:

```rust
use laravel::stream::{self, StreamExt};

let responses: Vec<_> = stream::iter(["laravel", "symfony", "rust-lang"])
    .map(|owner| client::get("https://api.github.com/orgs/{owner}").url_parameters([("owner", owner)]).send())
    .buffered(5)
    .collect()
    .await;
```

<a name="streaming-responses"></a>
## Streaming responses

For a large download, or an API that answers in pieces, such as an AI model that streams its reply, end the request with `stream()` instead of awaiting it. You get a `StreamedResponse` as soon as the headers arrive, and read its body as it comes in:

```rust
use laravel::http::client;
use laravel::stream::StreamExt;
use tokio::io::AsyncWriteExt;

let response = client::get("https://example.com/exports/orders.csv").ensure_successful().stream().await?;

let mut file = tokio::fs::File::create("storage/app/orders.csv").await?;
let mut chunks = response.chunks();

while let Some(chunk) = chunks.next().await {
    file.write_all(&chunk?).await?;
}
```

`StreamedResponse` has the same `status`, `header`, and status checks as `Response`. You may read its body once: with `chunks()` for raw bytes, `events()` for [server-sent events](#server-sent-events), or `into_response()` to read the rest into an ordinary `Response`.

When you stream, the [timeout](#timeouts) limits each wait for more of the body rather than the whole body, so a long stream that keeps sending never times out.

<a name="server-sent-events"></a>
### Server-sent events

Many AI APIs stream their replies as [server-sent events](https://developer.mozilla.org/en-US/docs/Web/API/Server-sent_events/Using_server-sent_events). `events()` gives you each event once it's complete. Each event has its `data()`, and `json()` decodes the data. This handler streams a reply from OpenAI on to the browser as an [`EventStream`](responses.md) response. It reads the API key from an `openai_key` field in the same `Services` config section as the [GitHub token](#authentication):

```rust
use laravel::config::Section;
use laravel::http::client;
use laravel::http::sse::EventStream;
use laravel::stream::StreamExt;

pub async fn chat(services: Section<Services>) -> laravel::Result<EventStream> {
    let events = client::post("https://api.openai.com/v1/chat/completions")
        .token(&services.openai_key)
        .json(json!({
            "model": "gpt-4o-mini",
            "stream": true,
            "messages": [{ "role": "user", "content": "Write a haiku about Rust." }],
        }))
        .ensure_successful()
        .stream()
        .await?
        .events();

    let pieces = events
        .take_while(|event| std::future::ready(!matches!(event, Ok(event) if event.data() == "[DONE]")))
        .filter_map(async |event| {
            let delta: serde_json::Value = event.ok()?.json().ok()?;

            delta["choices"][0]["delta"]["content"].as_str().map(str::to_owned)
        });

    Ok(EventStream::new(pieces))
}
```

<a name="configuring-the-client"></a>
## Configuring the client

Requests started with `client::get`, `client::post`, and the other module functions use your application's `Client`. The `Client` holds the request defaults, hooks that see each request, and the shared connections. Its defaults are fine for most applications:

| Setting | Default |
| --- | --- |
| `timeout` | 30 seconds |
| `connect_timeout` | 10 seconds |
| `user_agent` | `Laravel-Rust/` and the framework's version |

To change them, register your own client with `app.instance` in `src/app.rs`. It replaces the framework's client:

```rust
use laravel::http::client::Client;
use laravel::prelude::*;

Application::configure()
    .with_services(|app| {
        app.instance(
            Client::new()
                .timeout(10.seconds())
                .user_agent("Acme/1.0")
                .before_sending(|request| request.header("x-tenant", "acme"))
                .after_response(|response| tracing::debug!(status = %response.status(), "API response")),
        );
    })
```

Register the client with `instance`, not `singleton`, so requests work in other services' factories too.

`before_sending` hooks may change every request before the client sends it. `after_response` hooks see every response, including each retried attempt's. To limit a hook to one API, such as one that adds credentials, check the request's `url()`:

```rust
Client::new().before_sending(|request| {
    if request.url().is_ok_and(|url| url.host_str() == Some("api.example.com")) {
        request.token("secret")
    } else {
        request
    }
})
```

<a name="transport-options"></a>
### Transport options

For options such as a private certificate authority, mutual TLS, a proxy, or a redirect policy, use `configure_transport`. It receives reqwest's `ClientBuilder`. Name reqwest's types through `laravel::http::client::reqwest`, so they match the client's version:

```rust
use laravel::http::client::{Client, reqwest};

Client::new().configure_transport(|transport| {
    transport.redirect(reqwest::redirect::Policy::none())
})
```

You may also call `configure_transport` on one request, which leaves the client's shared connections alone.

<a name="dedicated-clients"></a>
### Dedicated clients

To give one integration its own settings and connections without changing the application's client, build a `Client` and start requests from it. It has the same `get`, `post`, and other methods, and `base_url` starts a [template](#base-urls-and-reusable-requests):

```rust
use laravel::http::client::Client;

let reports = Client::new().user_agent("Acme Reports/1.0");

let response = reports.get("https://reports.example.com/monthly").await?;
```

Keep a dedicated client in one of your [services](container.md), so its connections are reused. `client::fake()` still answers its requests in your tests.

<a name="logging"></a>
## Logging

Each request logs a `debug` line on the `laravel::http::client` target, with its method, URL, status, and `duration_ms`, or the reason it failed. To see them, set `RUST_LOG=laravel::http::client=debug`. URLs in logs and error messages leave out credentials and the query string, where API keys often appear.

When you [export traces](tracing.md#traces-across-services), each request runs in an `http_client` span and sends the W3C `traceparent` header, so the service you call can join the trace.

<a name="testing"></a>
## Testing

<a name="faking-responses"></a>
<a name="fake-lifetime-and-isolation"></a>
### Faking responses

Your tests never need to wait on another service or charge a real card. `client::fake()` answers your application's requests with fake responses, and records each request for your assertions. By default, every request gets an empty `200`:

```rust
use laravel::http::client;
use laravel::testing::prelude::*;

#[laravel::test]
async fn shows_a_github_profile(app: Application) {
    let http = client::fake();

    app.get("/profile").await.assert_ok();

    http.assert_sent_count(1);
}
```

Keep the handle that `client::fake()` returns alive while you exercise your application. When you drop it, requests reach the network again. Each test's fake covers only its own application, so tests that run at the same time never share one.

To fake specific URLs, pass URL patterns to `with`. A pattern may match anywhere in the URL, and `*` matches anything. Each request gets the fake of the first pattern that matches it. A fake may be a status number, a string body, a JSON value, or a response built with `client::response()`:

```rust
let http = client::fake()
    .with("api.github.com/users/*", json!({ "login": "taylorotwell", "name": "Taylor Otwell" }))
    .with("api.stripe.com/*", client::response().status(402).json(json!({ "error": "card_declined" })))
    .with("example.com/health", 503)
    .with("*", "Hello World");
```

To test what happens when a host can't be reached, use `client::failed_connection()`. Requests that match its pattern return an `Error::Connection`:

```rust
let http = client::fake().with("api.github.com/*", client::failed_connection());
```

Faked requests go through the client's hooks and retries as real requests do, but don't wait between retries.

> [!NOTE]
> The fake answers requests sent with `laravel::http::client`. It doesn't fake libraries that make their own requests, such as an SDK with its own HTTP client. Give those libraries a fake of their own, or point them at a local server.

<a name="response-sequences"></a>
### Response sequences

To give a URL different responses in turn, such as failing twice and then succeeding, use a `client::sequence()`. Each request gets the next response:

```rust
use laravel::http::client;

let http = client::fake().with(
    "api.github.com/*",
    client::sequence()
        .push(client::failed_connection())
        .push(503)
        .push(json!({ "login": "taylorotwell" })),
);
```

Once a sequence runs out, its requests fail with `Error::Invalid`. To keep returning a response instead, use `when_empty`, as in `client::sequence().push("Hello World").when_empty(404)`.

<a name="fake-callbacks"></a>
### Fake callbacks

When the response depends on the request, pass a closure. It receives the request, and returns any fake that `with` accepts:

```rust
use laravel::http::client::{self, Request};

let http = client::fake().with("api.example.com/*", |request: &Request| {
    if request.has_header("authorization", "Bearer secret") { 200 } else { 401 }
});
```

<a name="faking-streamed-responses"></a>
### Faking streamed responses

When your code calls `stream()`, a fake response's body arrives one line at a time. To fake a stream of server-sent events, give the response a body in the event stream format:

```rust
use laravel::http::client;
use laravel::testing::prelude::*;

#[laravel::test]
async fn chat_replies_stream(app: Application) {
    let http = client::fake().with(
        "api.openai.com/*",
        client::response().header("content-type", "text/event-stream").body(concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"lo!\"}}]}\n\n",
            "data: [DONE]\n\n",
        )),
    );

    app.get("/chat").await.assert_ok().assert_see("data: Hel").assert_see("data: lo!");
}
```

<a name="inspecting-requests"></a>
### Inspecting requests

The fake records every request your application sends while it's active, including each retry. `assert_sent` takes a closure that receives each request:

```rust
use laravel::http::Method;

http.assert_sent(|request| {
    request.method() == Method::POST
        && request.url() == "https://example.com/users"
        && request.has_header("x-first", "foo")
        && request.data()["name"] == "Taylor"
});

http.assert_not_sent(|request| request.url().contains("/posts"));
http.assert_sent_count(5);
http.assert_nothing_sent();
```

A request's `url` is the full URL, with its base URL and query string. `data` returns a JSON or form body as a `serde_json::Value`. To decode the body as your own type, use `json::<T>()`. To check an attached file, use `has_file` with the field and file name:

```rust
http.assert_sent(|request| request.has_file("report", "q3.pdf"));
```

For other checks, `sent()` returns every request, and `recorded()` pairs each one with its response:

```rust
let [(request, response)] = http.recorded().try_into().unwrap();

assert_eq!(response.status(), 500);
```

<a name="stray-requests"></a>
### Stray requests

A request that no pattern matches gets an empty `200`. To make sure your test fakes every request it expects, call `prevent_stray_requests`. A request that no pattern matches then fails with an `Error::Invalid` that names its method and URL:

```rust
let http = client::fake()
    .with("api.github.com/*", json!({ "login": "taylorotwell" }))
    .prevent_stray_requests();
```

To let some requests through to the network, such as requests to a service your test starts, allow their URL patterns:

```rust
let http = client::fake()
    .with("api.github.com/*", json!({ "login": "taylorotwell" }))
    .allow_stray_requests(["http://127.0.0.1:5000/*"]);
```
