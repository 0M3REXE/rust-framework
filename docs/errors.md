# Error handling

- [Introduction](#introduction)
- [Debug mode](#debug-mode)
- [Returning errors](#returning-errors)
    - [Defining your own errors](#defining-your-own-errors)
    - [Errors with their own status](#errors-with-their-own-status)
    - [Adding context](#adding-context)
- [HTTP errors](#http-errors)
    - [Aborting when a condition holds](#aborting-when-a-condition-holds)
    - [Headers](#headers)
- [Invalid input](#invalid-input)
- [Failures and expected outcomes](#failures-and-expected-outcomes)
    - [Reporting and carrying on](#reporting-and-carrying-on)
- [Error pages](#error-pages)
    - [Panics](#panics)
- [Customizing the error handler](#customizing-the-error-handler)
    - [Reporting errors](#reporting-errors)
    - [Ignoring errors by type](#ignoring-errors-by-type)
    - [Rendering errors](#rendering-errors)
    - [Adjusting every error response](#adjusting-every-error-response)
    - [Keeping input out of old input](#keeping-input-out-of-old-input)
    - [Errors from packages](#errors-from-packages)
    - [Inspecting errors](#inspecting-errors)
- [Testing errors](#testing-errors)

<a name="introduction"></a>
## Introduction

Error handling is ready the moment you create a Laravel Rust project. Return an error from a handler, and Laravel Rust renders it as a response: JSON for clients that expect JSON, and an error page for everyone else. When the error is a [failure](#failures-and-expected-outcomes), such as a lost database connection, Laravel Rust also logs it, so you can find out what went wrong.

To change how your application reports and renders errors, use `with_exceptions` in `src/app.rs`, as [Customizing the error handler](#customizing-the-error-handler) describes.

<a name="debug-mode"></a>
## Debug mode

The `APP_DEBUG` environment variable decides how much the user sees about a failure. With `APP_DEBUG=true`, a failure renders a detailed page with the error, where it happened, the errors that caused it, and the request. JSON responses gain the error's type, file, and line. Without debug mode, a failure's message shows as "Server Error", so a message meant for your logs never reaches your users.

During local development, set `APP_DEBUG` to `true`:

```ini
APP_DEBUG=true
```

> [!WARNING]
> Never enable debug mode in production. The details it shows are for you, not your users.

<a name="returning-errors"></a>
## Returning errors

Handlers and middleware that can fail return `laravel::Result`. Almost any error converts into Laravel Rust's `Error` with `?`, including an `anyhow::Error` from a library. Unless the error has a status of its own, it responds with `500 Internal Server Error`:

```rust
use laravel::prelude::*;

pub async fn show(Params(id): Params<i64>) -> laravel::Result<Json<User>> {
    let user = User::find_or_fail(id).await?;

    Ok(Json(user))
}
```

A database error in `find_or_fail` returns from the handler with a `500`. A missing user returns a `404`, because `find_or_fail`'s `ModelNotFound` error [has that status](#errors-with-their-own-status).

<a name="defining-your-own-errors"></a>
### Defining your own errors

An error type is a struct or an enum that implements `std::error::Error`. The [thiserror](https://docs.rs/thiserror) crate, which new applications already depend on, derives the implementation for you. `#[error("...")]` is the error's message, and it may show the error's fields, by name or by position:

```rust
#[derive(Debug, thiserror::Error)]
pub enum PaymentError {
    #[error("The card was declined: {reason}")]
    Declined { reason: String },

    #[error("The amount {0} is below the minimum")]
    BelowMinimum(u64),

    #[error("The receipt couldn't be saved")]
    Receipt(#[from] std::io::Error),
}
```

`#[from]` lets `?` convert the field's type into the variant, so an `io::Error` becomes `PaymentError::Receipt`, with the `io::Error` as its cause.

<a name="errors-with-their-own-status"></a>
### Errors with their own status

To give an error type a status, such as `409` for a conflicting booking, derive `Status` and add `#[status(..)]`. Every `?` that returns the error then responds with that status:

```rust
use laravel::exceptions::Status;

#[derive(Debug, thiserror::Error, Status)]
#[error("This time slot is already booked")]
#[status(409)]
pub struct BookingConflict;
```

On an enum, give each variant its own status. A variant without one is a `500`:

```rust
#[derive(Debug, thiserror::Error, Status)]
pub enum PaymentError {
    #[error("The card was declined: {reason}")]
    #[status(402)]
    Declined { reason: String },

    #[error("The amount {0} is below the minimum")]
    #[status(422)]
    BelowMinimum(u64),

    #[error("The receipt couldn't be saved")]
    Receipt(#[from] std::io::Error),
}
```

The status may be a number, such as `402`, or a `StatusCode`, such as `StatusCode::PAYMENT_REQUIRED`.

To give a status to an error type from another crate, map the type in `src/app.rs`. A mapping also overrides a derived status, such as a package's:

```rust
Application::configure()
    .with_exceptions(|exceptions, _| {
        exceptions.status::<laravel::db::sqlx::Error>(503);
    })
```

To give one error a status where you return it, wrap it with `Error::new`:

```rust
return Err(laravel::Error::new(409, BookingConflict));
```

<a name="adding-context"></a>
### Adding context

An error such as "No such file or directory" doesn't say what your application was doing. To record what it was doing, call `context` on the `laravel::Error`:

```rust
let invoice = Invoice::find_or_fail(id)
    .await
    .map_err(|error| error.context(format!("the invoice `{id}` can't be loaded")))?;
```

The context becomes the error's message, and the earlier message becomes its cause, so the logs read ``the invoice `42` can't be loaded: no such table: invoices``. The error keeps its type and its status, so a `404` with context is still a `404`. Context added with anyhow's `Context` trait works the same way.

Context is for you, not your users. Laravel Rust logs and reports it, and the [debug page](#debug-mode) shows it, but users never see it, so it may name IDs and tenants. A `404` with context still tells the user "Not Found". To write a message for users, see [Error pages](#error-pages).

<a name="http-errors"></a>
## HTTP errors

To tell the client "that page doesn't exist" or "you're not allowed to do that", use `abort!`. It returns from the handler right away, with a status and an optional message. Say your `User` has a `banned` field. This handler hides the profiles of banned users:

```rust
use laravel::prelude::*;

pub async fn show(Params(id): Params<i64>) -> laravel::Result<Json<User>> {
    let user = User::find_or_fail(id).await?;

    if user.banned {
        laravel::abort!(404);
    }

    Ok(Json(user))
}
```

The status may be a number or a `StatusCode`. The message takes the same arguments as `format!`:

```rust
laravel::abort!(StatusCode::FORBIDDEN);

laravel::abort!(409, "The name `{}` is taken.", user.name);
```

The `abort` function builds the same error as a value, without returning it. Use it to turn a missing value into an error, or to [add headers](#headers):

```rust
let user = User::find(id).await?.ok_or_else(|| laravel::abort(404))?;
```

<a name="aborting-when-a-condition-holds"></a>
### Aborting when a condition holds

`abort_if` returns an error when a condition is true, and `abort_unless` returns one when it's false. Say your `Post` has a `user_id` field. This handler lets only a post's author edit it:

```rust
use laravel::auth::Authenticated;
use laravel::prelude::*;
use laravel::view::View;

pub async fn edit(user: Authenticated<User>, Params(id): Params<i64>) -> laravel::Result<View> {
    let post = Post::find_or_fail(id).await?;

    laravel::abort_if(post.user_id != user.id, 403)?;

    Ok(view("posts.edit", data! { post }))
}
```

To turn a missing value into an HTTP error, use `or_abort`. Its `OrAbort` trait is in the [prelude](README.md#the-prelude):

```rust
let user = User::find(id).await?.or_abort(404)?;
```

<a name="headers"></a>
### Headers

Any error may carry headers, such as `Retry-After` on a `429`. Laravel Rust sends them however it renders the error:

```rust
use laravel::http::header;

return Err(laravel::abort(429).with_header(header::RETRY_AFTER, "60"));
```

<a name="invalid-input"></a>
## Invalid input

When a request's input isn't valid, return an `InvalidInput` error with a message for each field that's wrong. The `invalid!` macro builds one and returns it:

```rust
use laravel::validation::invalid;

invalid!(email => "That email is already invited.");
```

Laravel Rust handles the error as a failed [validation](validation.md#errors-and-old-input). A browser form redirects back with the errors and its old input. Other requests get a `422 Unprocessable Content`, and JSON clients get a `message` and the messages for each field:

```json
{
    "message": "That email is already invited.",
    "errors": {
        "email": ["That email is already invited."]
    }
}
```

<a name="failures-and-expected-outcomes"></a>
## Failures and expected outcomes

Laravel Rust treats an error according to its status:

- A **failure** has a server status, such as `500` or `503`. Laravel Rust reports it, which means it logs the failure and passes it to your [reporters](#reporting-errors). It hides the failure's message from users.
- An **expected outcome** has any other status, usually a client status such as `404`, `403`, or the `422` of invalid input. Laravel Rust doesn't report it, and it shows the message to the user.

Each report includes where the error happened: the `?` that converted it, or the `abort` that created it.

<a name="reporting-and-carrying-on"></a>
### Reporting and carrying on

Sometimes a failure shouldn't fail the whole request. A product page can still render without its recommendations, but someone should know that the recommendation service is down. `laravel::report` reports an error, and your code carries on.

Say your application has a `recommendations::for_product` function that calls the recommendation service and returns a `RecommendationsUnavailable` error when the service is down. This handler reports the error and shows the page without recommendations:

```rust
use laravel::prelude::*;
use laravel::view::View;

pub async fn show(Params(id): Params<i64>) -> laravel::Result<View> {
    let product = Product::find_or_fail(id).await?;

    let recommendations = recommendations::for_product(&product).await.unwrap_or_else(|error| {
        laravel::report(error);

        Vec::new()
    });

    Ok(view("products.show", data! { product, recommendations }))
}
```

Laravel Rust logs the error with the request's [context](logging.md#adding-context) and passes it to your reporters. It doesn't report expected outcomes, such as `laravel::report(laravel::abort(404))`.

<a name="error-pages"></a>
## Error pages

Requests that [expect JSON](requests.md#content-negotiation), and every request to a route in the `api` group, get errors as JSON, such as `{ "message": "Not Found" }`. Every other request gets an error page. Laravel Rust has a plain built-in page that shows the status and the message.

A client error, such as a `404` or a `409`, shows the message of the error that set its status. Write a message for users with `abort!` or `abort_with`, or with the `#[error("...")]` of an error type that [has its own status](#errors-with-their-own-status):

```rust
laravel::abort!(404, "That invoice doesn't exist.");
```

A `BookingConflict` [with a `409` status](#errors-with-their-own-status) tells the user "This time slot is already booked", even with context added. A failure, such as a `500`, tells the user "Server Error" unless debug mode is on.

To give your error pages your application's look, add a [view](views.md) named for a status, such as `resources/views/errors/404.html`. You may also add a view for a whole class of statuses, such as `errors/4xx.html` and `errors/5xx.html`. The view receives the `status` and the `message`, which is "Server Error" for a failure:

```html
{% extends "layouts.app" %}

{% block content %}
    <h1>{{ status }}</h1>
    <p>{{ message }}</p>
{% endblock %}
```

An [Inertia](inertia.md) application may render errors as a page component instead. Return the component's name from your `HandleInertiaRequests` middleware's `error_page` method. The component receives the `status` and `message` props, along with your shared props. The application skeleton includes an `Error` page that you may customize:

```rust
use laravel::inertia;

impl inertia::Middleware for HandleInertiaRequests {
    fn error_page(&self) -> Option<&str> {
        Some("Error")
    }
}
```

The error page replaces error views on every route that runs your Inertia middleware. To keep the error views of a server-rendered route, [exclude](middleware.md#excluding-middleware) the middleware from it with `without_middleware::<HandleInertiaRequests>()`. To give error pages a title and other metadata, see [Head metadata](head.md#error-pages).

<a name="panics"></a>
### Panics

When a handler panics, Laravel Rust catches the panic and renders a `500`, as it does for a returned failure. It [logs](logging.md#errors-and-panics) the panic with the file and line where it happened, and your application carries on serving other requests. Still, return errors for failures you expect, and keep panics for bugs.

<a name="customizing-the-error-handler"></a>
## Customizing the error handler

Configure error handling in `src/app.rs` with `with_exceptions`. The closure also receives your application's configuration, so you may, for example, report to an error tracker only when one is configured:

```rust
Application::configure()
    .with_exceptions(|exceptions, config| {
        // ...
    })
```

<a name="reporting-errors"></a>
### Reporting errors

Laravel Rust logs every failure. To also send failures of one type somewhere else, such as an error tracker, register a reporter for that type:

```rust
exceptions.report(|error: &PaymentError| {
    // Send the error to your error tracker...
});
```

To report every failure, whatever its type, use `report_all`. It receives Laravel Rust's `Error`, which you may [inspect](#inspecting-errors):

```rust
exceptions.report_all(|error| {
    // Send every failure to your error tracker...
});
```

A reporter that panics doesn't stop the request. Laravel Rust logs the panic and still sends the error response.

If your error tracker integrates with `tracing`, as Sentry does, you don't need a reporter. Laravel Rust logs every failure at the `error` level, so [adding the tracker's layer](logging.md#sentry) is enough.

<a name="ignoring-errors-by-type"></a>
### Ignoring errors by type

To keep failures that you expect and handle elsewhere out of your logs and reporters, ignore their type. For example, an application that retries a flaky partner API may ignore the HTTP client's connection errors:

```rust
use laravel::http::client::ConnectionError;

exceptions.dont_report::<ConnectionError>();
```

<a name="rendering-errors"></a>
### Rendering errors

To render errors of a type your own way, register a renderer for the type. The renderer receives the error, the request, and the error's status. It returns any response, or `None` to fall back to the default rendering.

Laravel Rust sends the renderer's response as it is, so include the status, or the response is a `200`. Your renderer also decides between JSON and a page, so check `expects_json` if it serves both. This renderer gives JSON clients the decline code, and renders an [Inertia page](inertia.md#rendering-an-error-as-a-page) for browsers:

```rust
use laravel::inertia::props;

exceptions.render(|error: &PaymentError, request, status| {
    let PaymentError::Declined { reason } = error else {
        return None;
    };

    if request.expects_json() {
        return Some((status, Json(json!({ "message": error.to_string(), "reason": reason }))).into_response());
    }

    let page = request.inertia()?.render("Billing/CardDeclined", props! { reason => reason });

    Some((status, page).into_response())
});
```

When a package registers a renderer for the same type, your application's renderer runs first. It may return `None` to leave the error to the package.

<a name="adjusting-every-error-response"></a>
### Adjusting every error response

To adjust every rendered error response, use `respond`. It receives the rendered response, the error, and the request:

```rust
exceptions.respond(|response, error, request| {
    // Return the response, or a new one...
    response
});
```

<a name="keeping-input-out-of-old-input"></a>
### Keeping input out of old input

When an invalid form redirects back, Laravel Rust flashes its input to the session as [old input](validation.md#errors-and-old-input). It never flashes `password`, `password_confirmation`, or `current_password`. To keep other sensitive fields out of the session, list them with `dont_flash`. Use dots for nested fields:

```rust
exceptions.dont_flash(["ssn", "card.number", "card.cvc"]);
```

<a name="errors-from-packages"></a>
### Errors from packages

Packages configure their own errors through `app.exceptions()` in their service provider's `register` method. It's the same `Exceptions` builder that `with_exceptions` gives you. Your application's `with_exceptions` runs after every provider, so your status mappings and renderers win for the same error type. See [Package development](packages.md#errors).

<a name="inspecting-errors"></a>
### Inspecting errors

In renderers, reporters, and tests, you may look inside an `Error`:

```rust
error.status();                         // its status, such as `StatusCode::PAYMENT_REQUIRED`
error.is::<PaymentError>();             // whether it's of a type
error.downcast_ref::<PaymentError>();   // the error, as its type
error.chain();                          // its context, then the error and the errors that caused it
error.location();                       // where it was made, such as `src/http/handlers/orders.rs:42:31`
```

<a name="testing-errors"></a>
## Testing errors

In [HTTP tests](testing.md), a response keeps the error it was rendered from, so you may assert on the error itself rather than the page. `assert_reported` checks that a request reported an error, including with `laravel::report`, and `assert_nothing_reported` checks that it reported none:

```rust
use laravel::testing::prelude::*;

#[laravel::test]
async fn a_declined_card_is_a_payment_error(app: Application) {
    app.post("/checkout")
        .await
        .assert_status(402)
        .assert_error::<PaymentError>()
        .assert_nothing_reported();
}

#[laravel::test]
async fn products_show_without_recommendations(app: Application) {
    app.get("/products/1").await.assert_ok().assert_reported::<RecommendationsUnavailable>();
}
```
