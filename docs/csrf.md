# CSRF protection

- [Introduction](#introduction)
- [How Laravel Omega protects your application](#how-laravel-protects-your-application)
- [Sending the token](#sending-the-token)
    - [Forms](#forms)
    - [JavaScript and Inertia](#javascript-and-inertia)
- [Excluding URIs from protection](#excluding-uris-from-protection)
- [Stricter protection](#stricter-protection)
- [Testing](#testing)

<a name="introduction"></a>
## Introduction

Laravel Omega protects your application from cross-site request forgery by default, so another site can't make a logged-in user's browser submit requests to your routes.

The `web` middleware group checks every request except `GET`, `HEAD`, and `OPTIONS`. It doesn't check stateless `api` routes.

<a name="how-laravel-protects-your-application"></a>
## How Laravel Omega protects your application

The `PreventRequestForgery` middleware, included in the `web` [middleware group](middleware.md#middleware-groups), combines two checks:

- If the browser's `Sec-Fetch-Site` header is `same-origin`, the middleware allows the request. This covers nearly every request from your own pages, and you don't need to do anything for it.
- If `Sec-Fetch-Site` is missing or has any other value, the request must carry the CSRF token from the user's [session](session.md). The middleware rejects a request without a valid token with a `419` response.

<a name="sending-the-token"></a>
## Sending the token

<a name="forms"></a>
### Forms

An HTML form sends the token in a hidden `_token` field. In a [view](templates.md#forms-and-csrf), `csrf_field()` renders it for you:

```html
<form method="POST" action="/profile">
    {{ csrf_field() }}
    <!-- ... -->
</form>
```

`csrf_token()` returns the token alone. In Rust, use `laravel::session::csrf_token()?` and `laravel::session::csrf_field()?`. They read the session, so they return an error outside `web` routes.

<a name="javascript-and-inertia"></a>
### JavaScript and Inertia

JavaScript requests usually need no extra work. Laravel Omega includes the token in an `XSRF-TOKEN` cookie on each response, and HTTP clients such as Axios and the [Inertia](inertia.md) client send it back in an `X-XSRF-TOKEN` header automatically.

You may also send the token yourself in an `X-CSRF-TOKEN` header. Keep these rules in mind:

- If a request carries more than one token, the `_token` field wins, then `X-CSRF-TOKEN`, then `X-XSRF-TOKEN`.
- The middleware looks for the `_token` field only in form and JSON bodies. For any other body, such as a file your route streams, send the token in a header.
- The middleware never reads the body of a route without a body limit, such as one with `LimitBody::none()`. Send its token in a header.
- In a multipart form, the middleware reads a `_token` field that comes before the first file without consuming the upload, so the route can still stream the form. A `_token` after a file counts only when the request has no token header.
- Logging in regenerates the token. Read the token each time you send a request, not once when the page loads.

<a name="excluding-uris-from-protection"></a>
## Excluding URIs from protection

Webhook senders, such as Stripe, can't know your user's CSRF token. Exclude their URIs and verify their requests with the provider's signature instead.

To exclude URIs, replace the middleware with one that lists them in `except`, where `*` is a wildcard:

```rust
use laravel::http::middleware::PreventRequestForgery;

.with_middleware(|middleware, _| {
    middleware.replace(PreventRequestForgery::new().except(["stripe/*", "webhooks/*"]));
})
```

Or exclude a single route with `without_middleware`:

```rust
route
    .post("/stripe/webhook", webhooks::stripe)
    .without_middleware::<PreventRequestForgery>();
```

<a name="stricter-protection"></a>
## Stricter protection

If you serve your application only over HTTPS and support only modern browsers, you may rely on `Sec-Fetch-Site` alone and reject every request it doesn't mark as `same-origin` with a `403`:

```rust
middleware.replace(PreventRequestForgery::new().origin_only());
```

If your application spans several subdomains that post to each other, allow requests from the same site too:

```rust
middleware.replace(PreventRequestForgery::new().allow_same_site());
```

<a name="testing"></a>
## Testing

Laravel Omega's [test client](testing.md) sends `Sec-Fetch-Site: same-origin`, so your tests don't need tokens. To test the protection itself, send the request as if it came from another site:

```rust
app.post("/profile")
    .header("sec-fetch-site", "cross-site")
    .await
    .assert_status(419);
```
