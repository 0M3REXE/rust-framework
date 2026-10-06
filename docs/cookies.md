# Cookies

- [Introduction](#introduction)
- [Reading Cookies](#reading-cookies)
- [Queueing Cookies](#queueing-cookies)
    - [Cookie Attributes](#cookie-attributes)
    - [Forgetting Cookies](#forgetting-cookies)
- [Cookies and Encryption](#cookies-and-encryption)
    - [Excluding Cookies From Encryption](#excluding-cookies-from-encryption)

<a name="introduction"></a>
## Introduction

`laravel::cookie` is your application's cookie jar, much like PHP Laravel's `Cookie` facade: its functions read the cookies the browser sent with the current request, and queue cookies to send back with the response. The `web` group encrypts cookies unless you exclude them, so clients can't read or forge their values. Routes outside it, such as your API's, send theirs as they are.

<a name="reading-cookies"></a>
## Reading Cookies

```rust
use laravel::cookie;

let theme = cookie::get("theme");       // Option<String>

if cookie::has("theme") {
    // ...
}
```

`get` sees queued cookies, too, so the rest of the request reads a cookie the way the browser will on the next request. To read only what the browser sent, use `request.cookie("theme")`.

<a name="queueing-cookies"></a>
## Queueing Cookies

You may queue a cookie from anywhere while handling a request. It's sent with the response, even when the response is an error or a redirect. A `(name, value)` pair is a cookie that lasts until the browser closes:

```rust
cookie::queue(("theme", "dark"));
```

Queueing a cookie with the same name again replaces it. To check whether a cookie is queued, or to stop it from being sent, use `has_queued` and `unqueue`.

<a name="cookie-attributes"></a>
### Cookie Attributes

For anything more, build a cookie with `Cookie`, like PHP Laravel's `cookie()` helper. Its lifetime is a [span](time.md), such as `30.days()`:

```rust
use laravel::cookie::{self, Cookie, SameSite};
use laravel::time::ToSpan;

cookie::queue(Cookie::new("remember", "1").max_age(30.days()));
cookie::queue(Cookie::new("theme", "dark").forever());                        // 400 days, as long as browsers allow
cookie::queue(Cookie::new("promo", "1").expires(laravel::now().end_of_day()?)); // until a time
cookie::queue(Cookie::new("embed", "1").same_site(SameSite::None).secure(true));
```

| Method | Attribute | |
| --- | --- | --- |
| `max_age(span)` | `Max-Age` | Keeps it this long: a span, or a `std::time::Duration`. Calendar units count from `laravel::now()`. |
| `expires(time)` | `Expires` | Keeps it until a time, a `Zoned` or a `Timestamp`. |
| `forever()` | `Max-Age` | Keeps it for 400 days, like PHP Laravel's `Cookie::forever`. |
| `path(path)`, `domain(domain)` | `Path`, `Domain` | Where it's sent. |
| `secure(bool)` | `Secure` | Sent only over HTTPS. |
| `http_only(bool)` | `HttpOnly` | Kept from JavaScript. `false` lets scripts read it. |
| `same_site(SameSite)` | `SameSite` | `Lax`, `Strict` or `None`: when it's sent with requests from other sites. |

Without `max_age`, `expires` or `forever`, a cookie lasts until the browser closes. Unless a cookie sets its own, it gets your session cookie's `Path`, `Domain`, `Secure` and `SameSite` attributes, and is `HttpOnly`, so JavaScript can't read it.

<a name="forgetting-cookies"></a>
### Forgetting Cookies

To remove a cookie from the browser, forget it, which queues an expired cookie of the same name:

```rust
cookie::forget("tour");
```

<a name="cookies-and-encryption"></a>
## Cookies and Encryption

The `EncryptCookies` middleware, in the `web` [middleware group](middleware.md#middleware-groups), encrypts every cookie your application sets, and decrypts each cookie the browser sends back, so your code only ever sees plain values.

Each value is bound to its cookie's name, so an encrypted value can't be moved to another cookie, and a value that doesn't decrypt is dropped, as if the browser hadn't sent it.

<a name="excluding-cookies-from-encryption"></a>
### Excluding Cookies From Encryption

If a cookie must be readable by JavaScript or another application, exclude it from encryption:

```rust
use laravel::cookie::EncryptCookies;

.with_middleware(|middleware, _| {
    middleware.replace(EncryptCookies::except(["theme"]));
})
```

For JavaScript to read it, also turn off `HttpOnly` when queueing the cookie:

```rust
laravel::cookie::queue(Cookie::new("theme", "dark").http_only(false));
```
