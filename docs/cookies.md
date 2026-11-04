# Cookies

- [Introduction](#introduction)
- [Reading cookies](#reading-cookies)
- [Sending cookies](#sending-cookies)
    - [Cookie attributes](#cookie-attributes)
    - [Deleting cookies](#deleting-cookies)
- [Cookies and encryption](#cookies-and-encryption)
    - [Excluding cookies from encryption](#excluding-cookies-from-encryption)
- [Testing](#testing)

<a name="introduction"></a>
## Introduction

Cookies are a handy place to remember small things about a visitor, such as a preferred theme or a dismissed banner. You read cookies from the incoming `Request`, and attach them to the response you return.

Routes in the `web` group encrypt their cookies, so clients can't read or change the values. Routes outside it, such as your API's, send cookies as they are. For data that should stay on your server, use the [session](session.md) instead.

<a name="reading-cookies"></a>
## Reading cookies

To read a cookie in a handler, call `cookie` on the request. It returns `None` when the browser didn't send the cookie:

```rust
use laravel::prelude::*;

pub async fn show(request: Request) -> String {
    let theme = request.cookie("theme").unwrap_or_else(|| "light".to_owned());

    format!("Your theme is {theme}")
}
```

In the `web` group, the values arrive decrypted.

<a name="sending-cookies"></a>
## Sending cookies

To send a cookie, attach it to the response with `with_cookie`. A `(name, value)` pair makes a cookie that lasts until the browser closes:

```rust
use laravel::prelude::*;

pub async fn update() -> Response {
    Response::new("Saved").with_cookie(("theme", "dark"))
}
```

Every response type has `with_cookie`, including redirects, views, and `Json`:

```rust
Redirect::to("/settings").with_cookie(("theme", "dark"))
```

A cookie replaces any cookie on the response with the same name, path, and domain. Middleware may attach cookies, too, to the response that `next.run(request)` returns. If your handler returns an error instead of a response, the cookies you attached aren't sent.

<a name="cookie-attributes"></a>
### Cookie attributes

To set a cookie's lifetime or other attributes, build it with `Cookie`. Its lifetime is a [span](time.md), such as `30.days()`:

```rust
use laravel::cookie::{Cookie, SameSite};
use laravel::prelude::*;

pub async fn update() -> Response {
    Response::new("Saved")
        .with_cookie(Cookie::new("remember", "1").max_age(30.days()))
        .with_cookie(Cookie::new("theme", "dark").forever())
        .with_cookie(Cookie::new("embed", "1").same_site(SameSite::None).secure(true))
}
```

| Method | Attribute | |
| --- | --- | --- |
| `max_age(span)` | `Max-Age` | Keeps the cookie for this long. |
| `expires(time)` | `Expires` | Keeps the cookie until a time, such as `laravel::now().end_of_day()?`. |
| `forever()` | `Max-Age` | Keeps the cookie for 400 days, as long as browsers allow. |
| `path(path)`, `domain(domain)` | `Path`, `Domain` | Where the browser sends the cookie. |
| `secure(bool)` | `Secure` | Sends the cookie only over HTTPS. |
| `http_only(bool)` | `HttpOnly` | Hides the cookie from JavaScript. Pass `false` to let scripts read it. |
| `same_site(SameSite)` | `SameSite` | Whether the browser sends the cookie with requests from other sites: `Lax`, `Strict`, or `None`. |

Unless you set them yourself, a cookie gets your session cookie's `Path`, `Domain`, `Secure`, and `SameSite` attributes, and it's `HttpOnly`. The defaults are right for most cookies.

<a name="deleting-cookies"></a>
### Deleting cookies

To remove a cookie from the browser, use `without_cookie`. It sends an expired cookie in its place:

```rust
use laravel::prelude::*;

pub async fn dismiss() -> Response {
    Response::new("Dismissed").without_cookie("tour")
}
```

A cookie that you set with a custom path or domain needs the same ones to be deleted, so pass a `Cookie` with them:

```rust
Response::new("Dismissed").without_cookie(Cookie::new("tour", "").path("/admin"))
```

<a name="cookies-and-encryption"></a>
## Cookies and encryption

The `EncryptCookies` middleware, part of the `web` [middleware group](middleware.md#middleware-groups), decrypts the cookies a request brings and encrypts the cookies on the response. It ignores a cookie that doesn't decrypt, such as one the browser changed, as if the browser hadn't sent it.

> [!WARNING]
> `EncryptCookies` encrypts only the cookies on the response that passes back through it. A middleware that runs outside it, such as a global middleware, sends its cookies unencrypted.

<a name="excluding-cookies-from-encryption"></a>
### Excluding cookies from encryption

If JavaScript or another application needs to read a cookie, exclude it from encryption in `src/app.rs`:

```rust
use laravel::cookie::EncryptCookies;

Application::configure()
    .with_middleware(|middleware, _| {
        middleware.replace(EncryptCookies::except(["theme"]));
    })
```

For JavaScript to read the cookie, also turn off `HttpOnly` when you attach it:

```rust
Response::new("Saved").with_cookie(Cookie::new("theme", "dark").http_only(false))
```

<a name="testing"></a>
## Testing

In tests, send a cookie with `cookie`, and check the cookies a response sets with `assert_cookie` and `assert_cookie_expired`. Both work with the plain values, so you don't need to encrypt or decrypt anything:

```rust
use laravel::testing::prelude::*;

#[laravel::test]
async fn the_theme_can_be_changed(app: Application) {
    app.get("/").cookie("theme", "dark").await.assert_see("Your theme is dark");

    app.post("/theme").await.assert_cookie("theme", "dark");

    app.post("/tour/dismiss").await.assert_cookie_expired("tour");
}
```

[Testing](testing.md#cookies-and-sessions) shows how to send a response's cookies back with the next request.
