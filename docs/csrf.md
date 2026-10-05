# CSRF Protection

- [Introduction](#introduction)
- [How Laravel Omega Protects Your Application](#how-laravel-protects-your-application)
    - [The Browser's Word](#the-browsers-word)
    - [CSRF Tokens](#csrf-tokens)
- [Sending the Token](#sending-the-token)
    - [Forms](#forms)
    - [JavaScript and Inertia](#javascript-and-inertia)
- [Excluding URIs From Protection](#excluding-uris-from-protection)
- [Stricter Protection](#stricter-protection)
- [Testing](#testing)

<a name="introduction"></a>
## Introduction

Cross-site request forgeries are a type of malicious exploit whereby unauthorized commands are performed on behalf of an authenticated user. Thankfully, Laravel Omega makes it easy to protect your application from cross-site request forgery (CSRF) attacks.

Imagine your application has a `/user/email` route that accepts a `POST` request to change the authenticated user's email address. Without CSRF protection, a malicious website could create an HTML form that points to your application's `/user/email` route and submits the malicious user's own email address. If an unsuspecting user of your application visits the malicious website while logged into your application, their email address would be changed in your application.

To prevent this vulnerability, every `POST`, `PUT`, `PATCH` and `DELETE` request is checked to make sure it really came from your application.

<a name="how-laravel-protects-your-application"></a>
## How Laravel Omega Protects Your Application

The `PreventRequestForgery` middleware, which the `web` [middleware group](middleware.md#middleware-groups) includes by default, takes care of everything. Like Laravel 13's middleware of the same name, it combines two checks.

<a name="the-browsers-word"></a>
### The Browser's Word

Modern browsers tell your application where a request came from, in the `Sec-Fetch-Site` header. When the browser says the request came from your application's own origin (`same-origin`), it's allowed right away. This covers the vast majority of requests, with nothing for you to do.

<a name="csrf-tokens"></a>
### CSRF Tokens

When the browser doesn't vouch for the request, such as with an older browser, or over plain HTTP, where browsers don't send `Sec-Fetch-Site`, the request must carry the CSRF token of the user's [session](session.md). Since a malicious website can't read your user's session, it can't forge this token.

A request without a valid token is rejected with a `419` response.

<a name="sending-the-token"></a>
## Sending the Token

<a name="forms"></a>
### Forms

An HTML form sends the token in a hidden `_token` field. In a [view](templates.md#forms-and-csrf), `csrf_field()` renders it, like Blade's `@csrf`:

```html
<form method="POST" action="/profile">
    {{ csrf_field() }}
    <!-- ... -->
</form>
```

`csrf_token()` gives the token itself, and in Rust, `laravel::csrf_token()` and `laravel::csrf_field()` do. Both need the request's session, so they work in the `web` group's routes.

<a name="javascript-and-inertia"></a>
### JavaScript and Inertia

You usually don't need to do anything for JavaScript requests. Laravel Omega sends the token in an `XSRF-TOKEN` cookie with each response. Popular HTTP clients, including Axios and the [Inertia](inertia.md) client, read this cookie and send its value back in an `X-XSRF-TOKEN` header automatically.

So does [htmx](htmx.md#csrf-protection), with `{{ htmx_config() }}` in your layout's `<head>`.

You may also send the token yourself, in an `X-CSRF-TOKEN` header. A form's `_token` field comes first, then `X-CSRF-TOKEN`, then `X-XSRF-TOKEN`, as in PHP Laravel. Read the token when you send the request, rather than once when the page loads: a login regenerates it.

<a name="excluding-uris-from-protection"></a>
## Excluding URIs From Protection

Sometimes you may wish to exclude a set of URIs from CSRF protection. For example, if you are using Stripe to process payments and are utilizing their webhook system, you will need to exclude your Stripe webhook handler route from CSRF protection since Stripe will not know what CSRF token to send to your routes.

Replace the middleware with one that excepts those URIs, where `*` is a wildcard:

```rust
use laravel::http::middleware::PreventRequestForgery;

.with_middleware(|middleware, _| {
    middleware.replace(PreventRequestForgery::new().except(["stripe/*", "webhooks/*"]));
})
```

Or exclude a single route, with `without_middleware`:

```rust
route
    .post("/stripe/webhook", webhooks::stripe)
    .without_middleware::<PreventRequestForgery>();
```

<a name="stricter-protection"></a>
## Stricter Protection

If your application is only served over HTTPS, and only supports modern browsers, you may rely on the browser's word alone, and turn away anything it doesn't vouch for with a `403`:

```rust
middleware.replace(PreventRequestForgery::new().origin_only());
```

On the other hand, if your application spans several subdomains that should be able to post to each other, allow requests from the same site, too:

```rust
middleware.replace(PreventRequestForgery::new().allow_same_site());
```

<a name="testing"></a>
## Testing

Laravel Omega's [test client](testing.md) sends `Sec-Fetch-Site: same-origin`, just like a browser on your application's own pages, so your tests pass the protection without any tokens. To test the protection itself, send the request as if it came from another site:

```rust
app.post("/profile")
    .header("sec-fetch-site", "cross-site")
    .await
    .assert_status(419);
```
