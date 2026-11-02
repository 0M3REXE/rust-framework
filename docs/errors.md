# Error handling

- [Introduction](#introduction)
- [Returning errors](#returning-errors)
    - [Defining your own errors](#defining-your-own-errors)
    - [Adding context](#adding-context)
    - [Errors with their own status](#errors-with-their-own-status)
- [HTTP errors](#http-errors)
    - [Aborting when a condition holds](#aborting-when-a-condition-holds)
    - [Headers](#headers)
- [Invalid input](#invalid-input)
- [Failures and expected outcomes](#failures-and-expected-outcomes)
    - [Reporting and carrying on](#reporting-and-carrying-on)
- [How errors are rendered](#how-errors-are-rendered)
    - [Debug mode](#debug-mode)
    - [Error pages](#error-pages)
    - [Panics](#panics)
- [Customizing the error handler](#customizing-the-error-handler)
    - [Reporting errors](#reporting-errors)
    - [Ignoring errors by type](#ignoring-errors-by-type)
    - [Keeping input out of old input](#keeping-input-out-of-old-input)
    - [Rendering errors](#rendering-errors)
    - [Adjusting every error response](#adjusting-every-error-response)
    - [Errors from packages](#errors-from-packages)
- [Inspecting errors](#inspecting-errors)
- [Testing errors](#testing-errors)

<a name="introduction"></a>
## Introduction

Error handling is ready the moment you create a Laravel Omega project. Return an error from a handler, and Laravel Omega logs it when it's a [failure](#failures-and-expected-outcomes) and renders it as a response: JSON for clients that expect it, and a page for everyone else. To customize reporting and rendering, use `with_exceptions` in `src/app.rs`.

<a name="returning-errors"></a>
## Returning errors

Handlers and middleware that can fail return `laravel::Result`. Laravel Omega's `Error` builds on [anyhow](https://docs.rs/anyhow), so almost any error, including an `anyhow::Result` from a library, converts with `?`. Unless the error has a status, it responds with `500 Internal Server Error`:

```rust
pub async fn show(users: Inject<Users>, Params(id): Params<u64>) -> laravel::Result<Json<User>> {
    let user = users.find(id).await?;   // a database error becomes a 500

    // ...
}
```

The `Error` keeps the original error's type and causes, its HTTP status, its headers, and the location where it was created.

<a name="defining-your-own-errors"></a>
### Defining your own errors

An error type is a struct or an enum that implements `std::error::Error`. These docs use the [thiserror](https://docs.rs/thiserror) crate, which new applications already depend on. In a package or another crate, add it with `cargo add thiserror`:

```rust
#[derive(Debug, thiserror::Error)]
#[error("This time slot is already booked")]
pub struct BookingConflict;
```

`#[error("...")]` is the error's message. It can show the error's fields, by name or by position:

```rust
#[derive(Debug, thiserror::Error)]
pub enum PaymentError {
    #[error("The card was declined: {reason}")]
    Declined { reason: String },

    #[error("The amount {0} is below the minimum")]
    BelowMinimum(u64),

    #[error("The payment provider couldn't be reached")]
    Network(#[from] reqwest::Error),
}
```

`#[from]` on a field implements `From`, so `?` turns a `reqwest::Error` into `PaymentError::Network`, with the `reqwest::Error` as its cause.

Without thiserror, implement `Display` and `std::error::Error` yourself. The result works the same way.

<a name="adding-context"></a>
### Adding context

To say what your application was doing when an error such as "No such file or directory" happened, call `context` on the `laravel::Error`:

```rust
let invoice = invoices
    .find(id)
    .await
    .map_err(|error| error.context(format!("the invoice `{id}` can't be loaded")))?;
```

The context becomes the error's message, and the earlier message becomes its cause. Each call adds one more, and the message reads from the outermost context inward, such as `checkout failed: the invoice `42` can't be loaded: no such table: invoices`.

The error keeps its type for [`status`](#errors-with-their-own-status), [`report`](#reporting-errors), and `is`, along with its status, its [headers](#headers), and its location. An `io::Error` with context is still an `io::Error`, and an `abort(503)` with context is still a `503`.

For an error that isn't a `laravel::Error` yet, such as an `io::Error`, convert it first with `laravel::Error::from(error).context(..)`. If your application already uses [anyhow](https://docs.rs/anyhow), its `Context` trait works on those errors too, but not on a `laravel::Result`.

With `RUST_BACKTRACE=1`, the error also captures the original error's backtrace, which you can read with `Error::backtrace()`.

<a name="errors-with-their-own-status"></a>
### Errors with their own status

To give an error type a status, such as `409` for a conflicting booking, derive `Status` and add a `#[status(..)]`. Every `?` that returns the error then responds with that status:

```rust
use laravel::exceptions::Status;

#[derive(Debug, thiserror::Error, Status)]
#[error("This time slot is already booked")]
#[status(409)]
pub struct BookingConflict;
```

On an enum, give each variant its own status. A `#[status(..)]` on the enum itself applies to the variants that don't have one. A variant with no status at all is a `500`:

```rust
#[derive(Debug, thiserror::Error, Status)]
pub enum PaymentError {
    #[error("The card was declined: {reason}")]
    #[status(402)]
    Declined { reason: String },

    #[error("The amount {0} is below the minimum")]
    #[status(422)]
    BelowMinimum(u64),

    #[error("The payment provider couldn't be reached")]
    Network(#[from] reqwest::Error),   // a 500
}
```

The status is a number, such as `402`, or a `StatusCode`, such as `StatusCode::PAYMENT_REQUIRED`. A number that isn't a status code fails to compile. `Status` works on error types written with or without thiserror, but not on generic types.

To give a status to an error type from another crate, such as `sqlx::Error`, map the type in `with_exceptions`. A mapping also overrides a derived status, such as a package's:

```rust
Application::configure()
    .with_exceptions(|exceptions, _| {
        exceptions.status::<sqlx::Error>(503);
    })
```

To give a single error a status where you return it, wrap it with `Error::new`, which takes a number or a `StatusCode`:

```rust
return Err(laravel::Error::new(409, BookingConflict));
```

<a name="http-errors"></a>
## HTTP errors

To tell the client "that page doesn't exist" or "you're not allowed to do that", use `abort!`. It returns from the handler right away with a status and an optional message:

```rust
laravel::abort!(404);

laravel::abort!(409, "That name is taken.");

laravel::abort!(409, "The name `{name}` is taken.");
```

The message takes the same arguments as `format!`. Laravel Omega reports `abort!(500)`, because it's a [failure](#failures-and-expected-outcomes), but not `abort!(404)`.

Every abort helper takes the status as a number or a `StatusCode`, so `abort!(404)` and `abort!(StatusCode::NOT_FOUND)` are the same.

> [!NOTE]
> A number that isn't an HTTP status code, such as `abort!(42)`, is a bug, so it panics. `abort_if` and `or_abort` check the status even when they don't abort, so you'll find the mistake the first time the code runs.

The `abort` and `abort_with` functions build the same error as a value: a `laravel::Error` with the status and message. Use them to [add headers](#headers) or to turn a missing value into an error:

```rust
let user = users.find(id).await?.ok_or_else(|| laravel::abort(404))?;
```

An error built this way does nothing until you return it. On its own, `laravel::abort(403);` lets the handler carry on, with a compiler warning.

<a name="aborting-when-a-condition-holds"></a>
### Aborting when a condition holds

`abort_if` returns an error when a condition is true, and `abort_unless` returns one when it isn't:

```rust
laravel::abort_if(!user.can_edit(&post), 403)?;
laravel::abort_unless(user.is_admin(), 403)?;
```

To turn a missing value into an HTTP error, use `or_abort` from the `OrAbort` trait, which the [prelude](README.md#the-prelude) includes:

```rust
let user = users.find(id).await?.or_abort(404)?;
```

<a name="headers"></a>
### Headers

Any error can carry headers, such as `Retry-After` on a `429`. Laravel Omega sends them however the error is rendered:

```rust
use laravel::http::header;

return Err(laravel::abort(429).with_header(header::RETRY_AFTER, "60"));
```

<a name="invalid-input"></a>
## Invalid input

When a request's input isn't valid, return `InvalidInput` with a message for each field that's wrong. The `invalid!` macro builds one and returns it. Laravel Omega handles it as a failed [validation](validation.md#errors-and-old-input). A browser form with a session redirects back with the errors and its old input, and other requests get a `422 Unprocessable Content`. JSON clients get a `message` and an `errors` object that lists each field's messages:

```rust
use laravel::validation::invalid;

invalid!(email => "That email is already invited.");
```

```json
{
    "message": "That email is already invited.",
    "errors": {
        "email": ["That email is already invited."]
    }
}
```

[Deserializing input](requests.md#deserializing-input) with `request.parse()` fails the same way, naming the field that didn't fit, such as "The email field is required."

<a name="failures-and-expected-outcomes"></a>
## Failures and expected outcomes

Laravel Omega treats an error according to its status:

- **Failures.** A failure has a server status, such as `500` or `503`. Laravel Omega reports it, which means it logs the failure and passes it to your [reporters](#reporting-errors), and hides its details from users.
- **Expected outcomes.** An expected outcome has any other status, usually a client status such as `404`, `403`, or invalid input's `422`. An `abort(304)` is one too. Laravel Omega doesn't report it, and it shows its message to the user.

Every report includes the error's `location`, which is the `?` that converted it or the `abort` that created it.

<a name="reporting-and-carrying-on"></a>
### Reporting and carrying on

Sometimes a failure shouldn't fail the whole request. A product page can still render without its recommendations, but someone should know the recommendation service is down. `laravel::report` reports an error without rendering it, so your code can carry on:

```rust
pub async fn show(product: Product) -> laravel::Result<View> {
    let recommendations = fetch_recommendations(&product).await.unwrap_or_else(|error| {
        laravel::report(error);
        Vec::new()
    });

    Ok(view("products.show", json!({ "product": product, "recommendations": recommendations })))
}
```

Laravel Omega logs the error with the request's [context](logging.md#adding-context) and passes it to your [reporters](#reporting-errors). Expected outcomes, such as `laravel::report(abort(404))`, and [ignored](#ignoring-errors-by-type) types aren't reported.

<a name="how-errors-are-rendered"></a>
## How errors are rendered

Laravel Omega renders an error according to what the client asked for:

- **JSON.** Requests that [expect JSON](requests.md#content-negotiation) get a body such as `{ "message": "Not Found" }`. Every request to a route in the `api` group gets JSON.
- **Pages.** Every other request gets your application's [error page](#error-pages), if it has one, or a plain page with the status and its message.

Unless [debug mode](#debug-mode) is on, a failure's message shows as "Server Error", so a message meant for your logs never reaches your users.

Laravel Omega renders an error where it happens, with the request as the handler received it, so a custom error response can use what middleware set up, such as the session. The response then passes back out through your middleware. Headers that a handler returns alongside an error, such as `([(header::RETRY_AFTER, "60")], abort(429))`, stay on the response.

<a name="debug-mode"></a>
### Debug mode

With `APP_DEBUG=true`, failures render a detailed page that shows the error, its type and where it was made, the errors that caused it, the route, and the request. JSON responses gain the error's type, `file`, `line`, and causes. Expected outcomes, such as a `404`, render normally even in debug mode.

The page's **Application frame** inspector highlights the first line of your own code in the error's stack trace, skipping framework code and your `vendor` and `target` directories. The page's heading and JSON responses point to where the error was converted with `?`. Template failures also show the template's source.

Some errors point to the code that caused them. A missing view points to its `view(..)` call, or to `route.view(..)` for a view route. An unregistered service points to the route registration for an `Inject<T>` argument, because the handler never ran, or to the `laravel::resolve::<T>()` call. An undefined database connection points to the connection lookup call. These locations appear in the page's source excerpt, JSON responses, and logs. A failure inside a registered service's factory keeps its original location.

> [!NOTE]
> The stack trace is the current thread's, so an error in a spawned task can't point back to the code that spawned it. Release builds without debug symbols may have no frames to show. When the inspector finds no frame of your own, the page shows the **Caller location**, where the error was converted, or for a [panic](#panics), the **Panic location**.

> [!WARNING]
> Never enable debug mode in production. The details it shows are for you, not your users.

<a name="error-pages"></a>
### Error pages

To give errors your application's look, add a [view](views.md) named for a status, such as `resources/views/errors/404.html`, or for a whole class of statuses, such as `errors/4xx.html` and `errors/5xx.html`:

```html
{% extends "layouts.app" %}

{% block content %}
    <h1>{{ status }}</h1>
    <p>{{ message }}</p>
{% endblock %}
```

The view receives the `status` and the `message`, which is "Server Error" for a failure. The most specific view wins. If no view matches, or the view itself fails to render, Laravel Omega uses the plain built-in page instead. JSON requests still get JSON, and failures still get the debug page in debug mode.

An [Inertia](inertia.md) application can render errors as a page component instead. Return the component's name from your `HandleInertiaRequests` middleware's `error_page` method:

```rust
impl inertia::Middleware for HandleInertiaRequests {
    fn error_page(&self) -> Option<&str> {
        Some("Error")
    }
}
```

The component receives the error's `status` and `message` as props, along with your shared props. A shared prop that fails to resolve is left out of the error page, so read shared props as optional there. The application skeleton includes an `Error` page that you can customize.

The error page replaces error views on every route that runs your Inertia middleware. Error views still render for other routes, and for a URL that matches no route. To keep the error views of server-rendered routes, [exclude](middleware.md#excluding-middleware) the middleware from them, one route at a time or for a whole group:

```rust
route.get("/contact", contact::show).without_middleware::<HandleInertiaRequests>();

route.prefix("/blog").without_middleware::<HandleInertiaRequests>().group(|route| {
    route.get("/", blog::index);
    route.get("/{post}", blog::show);
});
```

Error pages get the status reason as their title, such as `Not Found`, and the metadata you give them with `errors` and `error(status, ..)` in `with_head`. See [Head metadata](head.md#error-pages).

<a name="panics"></a>
### Panics

If a handler panics, Laravel Omega catches the panic and renders it as a `500`, the same as a returned failure, so your middleware and error pages, such as [Inertia's](inertia.md#error-pages), still apply. The panic is [logged](logging.md#errors-and-panics) with the file and line where it happened, and your application carries on serving other requests.

A panic in one of your error renderers or pages is caught too. Laravel Omega reports it and answers with a built-in `500`. In debug mode, that's always JSON with the panic message, whatever the request accepts. Otherwise, it's a plain "Server Error" page or JSON body.

A panic while Laravel Omega reads a [streamed response](responses.md#streamed-responses) comes after the status was sent, so it can't become an error page. Laravel Omega reports the panic and ends the response abruptly, so the client can tell it was cut short.

<a name="customizing-the-error-handler"></a>
## Customizing the error handler

Configure error handling in `src/app.rs` with `with_exceptions`. The closure also receives your application's configuration, so you can, for example, report to an error tracker only when one is configured:

```rust
Application::configure()
    .with_exceptions(|exceptions, config| {
        // ...
    })
```

<a name="reporting-errors"></a>
### Reporting errors

Laravel Omega logs failures with their type and causes. To also send failures of a type somewhere else, such as an error tracker, register a reporter for that type:

```rust
exceptions.report(|error: &PaymentGatewayDown| {
    // Send the error to your error tracker...
});
```

To report every failure, whatever its type, use `report_all`. It receives Laravel Omega's `Error`, which you can [inspect](#inspecting-errors) for its type and causes:

```rust
exceptions.report_all(|error| {
    // Send every failure to your error tracker...
});
```

If your error tracker integrates with `tracing`, as Sentry does, you don't need a reporter. Every failure is logged at the `error` level, so [adding its layer](logging.md#sentry) is enough.

<a name="ignoring-errors-by-type"></a>
### Ignoring errors by type

To keep routine failures out of your logs and reporters, ignore them by type:

```rust
exceptions.dont_report::<ClientDisconnected>();
```

<a name="keeping-input-out-of-old-input"></a>
### Keeping input out of old input

When an invalid form redirects back, its input is flashed to the session as [old input](validation.md#errors-and-old-input). Laravel Omega never flashes `password`, `password_confirmation`, or `current_password`. To keep other sensitive fields out of the session, list them with `dont_flash`. Use dots for nested fields:

```rust
exceptions.dont_flash(["ssn", "card.number", "card.cvc"]);
```

The list applies to `Redirect::with_input` too. Packages can add their own fields with `app.exceptions().dont_flash(..)`.

<a name="rendering-errors"></a>
### Rendering errors

To render errors of a type your own way, register a renderer for it. It receives the error, the request, and the error's status. It returns any response, or `None` to fall back to the default rendering:

```rust
exceptions.status::<PaymentFailed>(402).render(|error: &PaymentFailed, _request, status| {
    Some((status, format!("Please update your card: {error}")))
});
```

Laravel Omega sends the renderer's response as it is, so include the status, or the response will be a `200`. Your renderer also decides between JSON and a page, so check [`expects_json`](requests.md#content-negotiation) if it serves both. This one renders an [Inertia page](inertia.md#rendering-an-error-as-a-page) for browsers:

```rust
exceptions.status::<CardDeclined>(402).render(|error: &CardDeclined, request, status| {
    if request.expects_json() {
        return Some((status, Json(json!({ "message": error.to_string(), "code": error.code }))).into_response());
    }

    let page = request.inertia()?.render("Billing/CardDeclined", props! { code => error.code });

    Some((status, page).into_response())
});
```

When a type has several renderers, Laravel Omega tries the one registered last first, and a renderer that returns `None` passes the error to the next. Your application's renderers are registered after every package's, so they take precedence and can still leave some errors to the package.

<a name="adjusting-every-error-response"></a>
### Adjusting every error response

To adjust every rendered error response, use `respond`. It receives the rendered response, the error, and the request:

```rust
exceptions.respond(|response, error, request| {
    // Return the response, or a new one...
    response
});
```

<a name="errors-from-packages"></a>
### Errors from packages

Packages configure their own errors through `app.exceptions()` in their service provider's `register` method, with the same `Exceptions` builder as `with_exceptions`. Your application's `with_exceptions` runs after every provider's `register`, so your status mappings and renderers win for the same error type. See [Package development](packages.md#errors).

<a name="inspecting-errors"></a>
## Inspecting errors

In renderers, reporters, and tests, you can look inside an `Error`:

```rust
error.status();                         // its explicit status, else its type's #[status], else 500
error.is::<PaymentFailed>();            // whether it's of a type
error.downcast_ref::<PaymentFailed>();  // the error, as its type
error.chain();                          // its context, then the error and the errors that caused it
error.location();                       // where it was made, such as `src/http/handlers/orders.rs:42:31`
```

<a name="testing-errors"></a>
## Testing errors

In [HTTP tests](testing.md), a response keeps the error it was rendered from, so you can assert on the error itself rather than the page:

```rust
let response = app.post("/checkout").await;

response
    .assert_status(402)
    .assert_error::<PaymentFailed>()
    .assert_nothing_reported();

app.get("/reports").await.assert_server_error().assert_reported::<DiskFull>();
```

`assert_reported` also sees errors passed to `laravel::report`, so `.assert_ok().assert_reported::<RecommendationsUnavailable>()` checks that a request [carried on](#reporting-and-carrying-on) after a failure.

When an assertion fails on an error response, the failure message shows the error and its causes.
