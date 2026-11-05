# Requests

- [Introduction](#introduction)
- [Typed, validated input](#typed-validated-input)
- [Accessing the request](#accessing-the-request)
- [Request path, host, and method](#request-path-host-and-method)
- [Request headers](#request-headers)
- [Content negotiation](#content-negotiation)
- [Input](#input)
    - [Retrieving input](#retrieving-input)
    - [Typed input values](#typed-input-values)
    - [Determining if input is present](#determining-if-input-is-present)
    - [Deserializing input](#deserializing-input)
    - [Old input](#old-input)
    - [The raw body and JSON](#the-raw-body-and-json)
- [Files](#files)
    - [Retrieving uploaded files](#retrieving-uploaded-files)
    - [File names, types, and extensions](#file-names-types-and-extensions)
    - [Keeping uploaded files](#keeping-uploaded-files)
- [Input in middleware](#input-in-middleware)
    - [Changing input](#changing-input)
    - [Transforming input](#transforming-input)
- [Cookies](#cookies)

<a name="introduction"></a>
## Introduction

Laravel Rust's `Request` gives you everything the client sent: its input, headers, cookies, and uploaded files. For most forms and API endpoints, you won't even need it, because a typed struct can describe the input and validate it before your handler runs.

<a name="typed-validated-input"></a>
## Typed, validated input

Describe the input you expect as a type, and take a `Valid<T>` argument in your handler:

```rust
use laravel::prelude::*;
use laravel::validation::{Valid, Validate};

#[derive(Deserialize, Validate)]
#[validate(anyone)]
pub struct NewUser {
    #[validate(required, max_length = 100)]
    name: String,
}

pub async fn store(Valid(user): Valid<NewUser>) -> Redirect {
    // Store the user...

    Redirect::route(users::index, ())
}
```

Your handler runs only once the input fits its type and passes its rules. Otherwise, Laravel Rust redirects a browser form back with its errors and old input, and API clients get a `422` JSON response. `Valid<T>` reads the request body, so it must be the handler's last argument. [Validation](validation.md) lists the available rules.

For untyped input, files, or headers, take a `Request` instead.

<a name="accessing-the-request"></a>
## Accessing the request

To get the current request in a handler, take a `Request` argument:

```rust
use laravel::prelude::*;

pub async fn store(request: Request) -> laravel::Result<Redirect> {
    let name = request.string("name").or_abort(422)?;

    // Store the user...

    Ok(Redirect::route(users::index, ()))
}
```

A handler's `Request` has already read the body, so JSON and form input are ready to use. Like `Valid<T>`, it must be the handler's last argument. The examples on the rest of this page call methods on this `request`.

<a name="request-path-host-and-method"></a>
## Request path, host, and method

These methods describe where the request was sent:

```rust
use laravel::http::Method;

request.path();      // "/users/1"
request.url();       // "https://example.com/users/1", without the query string
request.full_url();  // "https://example.com/users/1?tab=posts"
request.root();      // "https://example.com"
request.host();      // "example.com"
request.is_secure(); // Whether it was made over HTTPS
request.ip();        // The client's IP address

if request.resembles("admin/*") {
    // The path matches the pattern...
}

if request.method() == Method::POST {
    // ...
}
```

Behind a load balancer, `ip`, `host`, and `is_secure` describe the original request only once you [trust the load balancer as a proxy](middleware.md#trusting-proxies).

To link to the current page with its query string changed, such as for sorting or pagination, use `full_url_with_query` to add or replace parameters, and `full_url_without_query` to remove them:

```rust
request.full_url_with_query([("sort", "name")]); // "https://example.com/users?page=2&sort=name"
request.full_url_without_query(["page"]);        // "https://example.com/users"
```

To read a route parameter outside a handler's arguments, such as in middleware, see [Accessing the current route](routing.md#accessing-the-current-route).

<a name="request-headers"></a>
## Request headers

Read a single header, the bearer token, or every header at once:

```rust
let agent = request.header("user-agent"); // Option<&str>
let token = request.bearer_token();       // From `Authorization: Bearer ...`
let headers = request.headers();
```

<a name="content-negotiation"></a>
## Content negotiation

These methods describe what kind of response the client wants:

```rust
request.expects_json(); // An `api` route, a client that asked for JSON, or an AJAX request
request.wants_json();   // The client's preferred type is JSON
request.ajax();         // An `X-Requested-With: XMLHttpRequest` request
request.prefetch();     // The browser is prefetching the page
```

The [error handler](errors.md) uses `expects_json` to choose between a JSON error and an HTML page, so clients of `api` routes get JSON errors even without an `Accept` header.

To respond in whichever format the client prefers, pass the types you offer to `prefers`. It follows the `Accept` header's order and quality values, accepts short names such as `"json"`, and returns `None` when the client accepts none of them. This handler serves a docs page as Markdown to AI agents that ask for it, and as HTML to browsers:

```rust
use laravel::http::header;
use laravel::prelude::*;

pub async fn show(request: Request) -> Response {
    let markdown = "# Installation\n\nRun `cargo install laravel-rust-cli`.";

    match request.prefers(&["text/html", "text/markdown"]) {
        Some("text/markdown") => ([(header::CONTENT_TYPE, "text/markdown")], markdown).into_response(),
        _ => view("docs.page", data! { markdown }).into_response(),
    }
}
```

`accepts(&["text/csv"])` tells you whether the client accepts any of the given types.

<a name="input"></a>
## Input

<a name="retrieving-input"></a>
### Retrieving input

Input merges the query string with a JSON, URL-encoded, or `multipart/form-data` body, so you read it the same way whichever HTTP method or content type the request used:

```rust
let all = request.all();          // &Map<String, Value>
let name = request.input("name"); // Option<&Value>
```

Use "dot" notation to reach nested input, whether from a JSON body or form fields such as `user[name]` and `tags[]`:

```rust
let name = request.input("user.name");
let first_tag = request.input("tags.0");
```

To read only the query string, use `query`. It returns the text as it arrived:

```rust
let search = request.query("search"); // Option<String>
```

The default middleware trim whitespace from input and turn empty strings into `null`, for the query string and the body alike. A body over the route's [size limit](middleware.md#body-size) gets a `413 Payload Too Large` response.

<a name="typed-input-values"></a>
### Typed input values

Input values are JSON, so these helpers retrieve them as the type you want:

```rust
let name = request.string("name");       // Option<&str>
let age = request.integer("age");        // Option<i64>, parsing strings from forms
let subscribe = request.boolean("subscribe");
```

`boolean` suits checkboxes. It returns `true` for `true`, `1`, `"1"`, `"true"`, `"on"`, and `"yes"`, and `false` for everything else, including missing input.

For any other type, such as a date, an enum, a float, or a list, use `get`. It parses numbers and booleans from form and query string text, and returns `None` for missing input. A value that doesn't fit the type is a `422` error that names the field:

```rust
use laravel::time::civil::Date;

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Active,
    Archived,
}

let status: Option<Status> = request.get("status")?;
let max_price: f64 = request.get("max_price")?.unwrap_or(100.0);
let since: Option<Date> = request.get("since")?;
```

To retrieve a subset of the input, use `only` or `except`:

```rust
let credentials = request.only(&["email", "password"]);
let everything_else = request.except(&["password"]);
```

<a name="determining-if-input-is-present"></a>
### Determining if input is present

`request.has("name")` checks whether a field is present, even with an empty value. `request.filled("name")` checks that it's present and not empty.

<a name="deserializing-input"></a>
### Deserializing input

When a handler needs several fields, deserialize the input into a type of your own with `parse`. Unlike `Valid<T>`, `parse` only decodes the input, and doesn't run validation rules:

```rust
use laravel::prelude::*;

#[derive(Deserialize)]
pub struct NewUser {
    name: String,
    email: String,
    #[serde(default)]
    subscribe: bool,
}

pub async fn store(request: Request) -> laravel::Result<Redirect> {
    let user: NewUser = request.parse()?;

    // Store the user...

    Ok(Redirect::route(users::index, ()))
}
```

`parse` reads form text as whatever type the field asks for, so `age=42` becomes a `u32`, and a checked checkbox's `on` becomes `true`. Nested fields such as `address[city]` or `items[0][sku]` deserialize into nested structs and lists.

If the input doesn't fit, `parse` fails with [`InvalidInput`](errors.md#invalid-input), which names every wrong field. Like a failed validation, it redirects a browser form back, or gives other requests a `422`. Its messages read like "The email field is required."

<a name="old-input"></a>
### Old input

When a form fails validation, Laravel Rust flashes its input to the session, so you can refill the form with what the user typed. `old` retrieves it on the next request:

```rust
let name = request.old("name"); // Option<Value>
```

`old` returns `None` when the field is absent or the request has no session. To flash input yourself, use `Redirect::back().with_input(request.all())`. [Inertia](inertia.md) forms keep their own input, so they don't need `old`.

<a name="the-raw-body-and-json"></a>
### The raw body and JSON

Input is always a map of fields, so a JSON body that's a list or a single value, such as `[{"sku": "A"}]`, isn't available as input. Deserialize the whole body into any type with `json` instead:

```rust
use laravel::prelude::*;

#[derive(Deserialize)]
pub struct Item {
    sku: String,
    quantity: u32,
}

pub async fn import(request: Request) -> laravel::Result<String> {
    let items: Vec<Item> = request.json()?;

    // Import the items...

    Ok(format!("Imported {} items", items.len()))
}
```

A body that isn't JSON is a `400` error. JSON that doesn't fit the type is a `422` error that names the field, such as "The 1.sku field is required."

When you need the exact bytes the client sent, such as to verify a webhook's signature, use `content`. It returns `None` for `multipart/form-data` bodies:

```rust
let payload = request.content().or_abort(400)?;
let signature = request.header("stripe-signature").or_abort(400)?;

// Verify the signature against the payload...
```

<a name="files"></a>
## Files

<a name="retrieving-uploaded-files"></a>
### Retrieving uploaded files

Files arrive in a `multipart/form-data` body, and you read the form's other fields as ordinary input. Retrieve an uploaded file with `file`, which returns an `UploadedFile`:

```rust
use laravel::prelude::*;

pub async fn update(request: Request) -> laravel::Result<Redirect> {
    if let Some(avatar) = request.file("avatar") {
        // ...
    }

    Ok(Redirect::back())
}
```

`has_file("avatar")` checks for a file. A file input left empty uploads nothing, so `has_file` is `false` for it.

File fields use "dot" notation like input, so a `multiple` input named `photos[]` gives you `photos.0`, `photos.1`, and so on. `files` returns all of them at once:

```rust
for photo in request.files("photos") {
    // ...
}
```

To check a file's type and size before you use it, declare it as an `UploadedFile` field of a [validated struct](validation.md#files).

A form with uploads may be up to 16 MB, and may upload at most 20 files. Give routes that accept large files a [`LimitUploads`](middleware.md#body-size) of their own, such as `.middleware(LimitUploads::megabytes(100))`. A form over a limit gets a `413` response.

<a name="file-names-types-and-extensions"></a>
### File names, types, and extensions

An `UploadedFile` describes the uploaded file:

```rust
let name = avatar.client_name();          // "Taylor's photo.PNG"
let size = avatar.size();                 // In bytes
let content_type = avatar.content_type(); // Some("image/png")
let extension = avatar.extension();       // Some("png")
```

Laravel Rust detects `content_type` and `extension` from the file's bytes, not from the name the user gave it. They're `None` for formats it doesn't recognize, such as plain text.

> [!WARNING]
> `client_name`, `client_extension`, and `client_content_type` return what the user's browser claimed. Never trust them to decide what a file is, and never use the client name as a path.

<a name="keeping-uploaded-files"></a>
### Keeping uploaded files

Laravel Rust saves uploads in a temporary directory, and deletes each one once the request is done with it. To keep an upload, copy it to a [filesystem disk](filesystem.md):

```rust
let path = avatar.store("avatars").disk("public").await?;
let path = avatar.store_as("avatars", "profile.png").disk("public").await?;
```

`store` generates a filename, and `store_as` uses yours. Both return the file's path on the disk, which you may save in your database. Leave out `.disk(..)` to use the default disk.

<a name="input-in-middleware"></a>
## Input in middleware

[Middleware](middleware.md) receive a `Request` too, but the request doesn't read its body until something asks for it. To read body input in middleware, load it first:

```rust
use laravel::http::{Next, Request, Response, middleware};

#[middleware]
pub async fn log_search(mut request: Request, next: Next) -> laravel::Result<Response> {
    request.load_input().await?;

    tracing::info!(search = request.string("search"), "Searching");

    Ok(next.run(request).await)
}
```

<a name="changing-input"></a>
### Changing input

Middleware may change the input the rest of your application sees. These methods may need to read the body, so they're `async`:

```rust
request.merge(json!({ "source": "import" })).await?; // Add input, replacing the same keys
request.replace(json!({ "only": "this" })).await?;   // Replace all input
```

<a name="transforming-input"></a>
### Transforming input

To change input whenever it's read, without forcing the body to load, use `transform_input`. The transform runs on any input read so far, and again on the body once the request reads it. The default middleware that trim strings and convert empty strings to `null` work this way:

```rust
use laravel::http::{Next, Request, Response, middleware};
use serde_json::Value;

#[middleware]
pub async fn lowercase_emails(mut request: Request, next: Next) -> Response {
    request.transform_input(|input| {
        if let Some(Value::String(email)) = input.get_mut("email") {
            *email = email.to_lowercase();
        }
    });

    next.run(request).await
}
```

<a name="cookies"></a>
## Cookies

To read a cookie the browser sent, use `cookie`. Routes in the `web` middleware group receive it already decrypted:

```rust
let theme = request.cookie("theme"); // Option<String>
```

To set or delete cookies, attach them to the response, as [Cookies](cookies.md#sending-cookies) describes.
