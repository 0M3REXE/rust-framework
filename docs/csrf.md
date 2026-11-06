# CSRF protection

- [Introduction](#introduction)
- [How Laravel Rust protects your application](#how-laravel-protects-your-application)
- [Sending the token](#sending-the-token)
    - [Forms](#forms)
    - [JavaScript and Inertia](#javascript-and-inertia)
- [Excluding URIs from protection](#excluding-uris-from-protection)
- [Stricter protection](#stricter-protection)
- [Testing](#testing)

<a name="introduction"></a>
## Introduction

Cross-site request forgery (CSRF) is an attack in which another website makes a logged-in user's browser send a request to your application. Say your application has a `/user/email` route that changes the user's email address. A malicious site could include a hidden form that posts to that route, with the attacker's email address, and submit it when your user visits. Your user's browser sends their session cookie along, so without protection, your application would change the email address.

Laravel Rust protects your application from these requests by default. The `web` [middleware group](middleware.md#middleware-groups) checks every request except `GET`, `HEAD`, and `OPTIONS`, so keep routes that change data behind those methods. Stateless `api` routes aren't checked, because they don't use the session cookie.

<a name="how-laravel-protects-your-application"></a>
## How Laravel Rust protects your application

The `PreventRequestForgery` middleware in the `web` group combines two checks:

- If the browser's `Sec-Fetch-Site` header is `same-origin`, the middleware allows the request. Modern browsers send this header over HTTPS, so it covers nearly every request from your own pages.
- Otherwise, the request must carry the CSRF token from the user's [session](session.md). The middleware rejects a request without a valid token with a `419` response.

Another site can't read your user's token, so it can't forge a request that carries it.

<a name="sending-the-token"></a>
## Sending the token

<a name="forms"></a>
### Forms

An HTML form sends the token in a hidden `_token` field. In a [view](templates.md#forms-and-csrf), `csrf_field()` renders the field for you:

```html
<form method="POST" action="/profile">
    {{ csrf_field() }}
    <!-- ... -->
</form>
```

`csrf_token()` returns the token alone. In Rust, call `laravel::session::csrf_token()?` or `laravel::session::csrf_field()?`. They read the session, so they return an error outside `web` routes.

<a name="javascript-and-inertia"></a>
### JavaScript and Inertia

JavaScript requests usually need no extra work. The CSRF middleware puts the token in an `XSRF-TOKEN` cookie on each response from a `web` route, and HTTP clients such as Axios and the [Inertia](inertia.md) client send it back in an `X-XSRF-TOKEN` header automatically.

You may also send the token yourself in an `X-CSRF-TOKEN` header, such as from a `<meta>` tag that your page renders with `csrf_token()`. Logging in changes the token, so read it each time you send a request, not once when the page loads.

<a name="excluding-uris-from-protection"></a>
## Excluding URIs from protection

Webhook senders, such as Stripe, can't know your user's CSRF token. Exclude their URIs, and verify their requests with the provider's signature instead.

To exclude URIs, replace the middleware in `src/app.rs` with one that lists them in `except`, where `*` is a wildcard:

```rust
use laravel::http::middleware::PreventRequestForgery;

.with_middleware(|middleware, _| {
    middleware.replace(PreventRequestForgery::new().except(["stripe/*", "webhooks/*"]));
})
```

Or exclude a single route in your route file, with `without_middleware`:

```rust
use laravel::http::middleware::PreventRequestForgery;

route
    .post("/stripe/webhook", webhooks::stripe)
    .without_middleware::<PreventRequestForgery>();
```

<a name="stricter-protection"></a>
## Stricter protection

If you serve your application only over HTTPS and support only modern browsers, you may rely on `Sec-Fetch-Site` alone. The middleware then stops using tokens, including the `XSRF-TOKEN` cookie, and rejects every request that the browser doesn't mark as `same-origin` with a `403`:

```rust
use laravel::http::middleware::PreventRequestForgery;

.with_middleware(|middleware, _| {
    middleware.replace(PreventRequestForgery::new().origin_only());
})
```

If your application spans several subdomains that post to each other, allow requests from the same site too, with `PreventRequestForgery::new().allow_same_site()`.

<a name="testing"></a>
## Testing

Laravel Rust's [test client](testing.md) sends `Sec-Fetch-Site: same-origin`, so your tests don't need tokens. To test the protection itself, send the request as if it came from another site:

```rust
use laravel::testing::prelude::*;

#[laravel::test]
async fn forged_requests_are_rejected(app: Application) {
    app.post("/profile")
        .header("sec-fetch-site", "cross-site")
        .await
        .assert_status(419);
}
```
