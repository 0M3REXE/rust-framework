# URL generation

- [Introduction](#introduction)
- [URLs for routes](#urls-for-routes)
    - [Route parameters](#route-parameters)
    - [Domain parameters](#domain-parameters)
    - [Your own types as parameters](#your-own-types-as-parameters)
- [URLs for paths](#urls-for-paths)
    - [Packages' assets](#packages-assets)
- [Signed URLs](#signed-urls)
    - [Validating signed route requests](#validating-signed-route-requests)
    - [Responding to invalid signed routes](#responding-to-invalid-signed-routes)
- [Outside of a request](#outside-of-a-request)

<a name="introduction"></a>
## Introduction

Laravel Rust's URL helpers build links to your routes and paths, for templates, API responses, emails, and redirects. A link names its route's handler, so it follows the route when the route's URI changes, and the compiler catches every link to a handler you rename or remove.

<a name="urls-for-routes"></a>
## URLs for routes

Routes don't have names. Instead, generate a route's URL from its handler with `url::route`. Say your route file has `route.get("/users/{user}", users::show)`:

```rust
use laravel::url;

let url = url::route(users::show, 1)?; // "http://example.com/users/1"
```

`route` returns a `laravel::Result`, because the handler might not handle any route, or a parameter might be missing. In a handler, `?` turns the failure into an [error](errors.md) response.

Templates can't name a function, so they use the handler's path instead: `{{ route("users::show", user) }}`. See [Templates](templates.md#urls). To redirect to a route, use [`Redirect::route`](responses.md#redirecting-to-routes), which takes the same parameters.

<a name="route-parameters"></a>
### Route parameters

Parameters fill the route's `{placeholders}` in order. Pass a single value, a tuple of values, or `()` for none. You may also pass parameters by name, and named parameters that don't match a placeholder go into the query string:

```rust
url::route(home::show, ())?;                                 // "http://example.com"
url::route(users::show, 1)?;                                 // "http://example.com/users/1"
url::route(comments::show, (1, 2))?;                         // "http://example.com/posts/1/comments/2"
url::route(users::index, [("page", 2)])?;                    // "http://example.com/users?page=2"
url::route(users::show, [("user", "1"), ("tab", "posts")])?; // "http://example.com/users/1?tab=posts"
```

To leave out trailing [optional parameters](routing.md#optional-parameters), don't pass them. A `None` leaves out its parameter too, so you may pass the `Option` values your handler received. For a route at `/archive/{year?}/{month?}`:

```rust
url::route(archive::show, ())?;         // "http://example.com/archive"
url::route(archive::show, (2026, 10))?; // "http://example.com/archive/2026/10"
url::route(archive::show, (year, month))?;
```

<a name="domain-parameters"></a>
### Domain parameters

For a route in a [domain group](routing.md#domain-routing), the domain supplies the URL's host. Always pass its domain parameters, because Laravel Rust never takes them from the current request. Positional parameters fill the domain first, then the path. For a route at `/users/{user}` in a `{account}.example.com` group:

```rust
url::route(users::show, ("acme", 42))?;                           // "http://acme.example.com/users/42"
url::route(users::show, [("account", "acme"), ("user", "42")])?;  // "http://acme.example.com/users/42"
```

<a name="your-own-types-as-parameters"></a>
### Your own types as parameters

Strings, integers, UUIDs, and ULIDs work as parameters, and so do [models](models.md), by their route key. To pass another type of your own, implement `RouteParam`:

```rust
use laravel::url::{self, RouteParam};

pub struct Slug(pub String);

impl RouteParam for Slug {
    fn to_route_param(&self) -> String {
        self.0.clone()
    }
}

let url = url::route(posts::show, &Slug("hello-world".to_owned()))?;
```

<a name="urls-for-paths"></a>
## URLs for paths

The `to` helper generates an absolute URL for any path in your application:

```rust
use laravel::url;

let url = url::to("/about"); // "http://example.com/about"
```

A full URL, such as `https://laravel.com`, comes back unchanged.

<a name="packages-assets"></a>
### Packages' assets

`vendor_asset` generates the URL of an asset served by a [package](packages.md#assets). The URL includes a hash of the file, so it changes whenever the file does, and browsers never use a stale copy:

```rust
let url = url::vendor_asset("inspire", "inspire.css"); // "http://example.com/vendor/inspire/inspire.css?id=34b6aba934cd2bfe"
```

<a name="signed-urls"></a>
## Signed URLs

Some links act on the user's behalf without asking them to log in, such as an unsubscribe link in an email. A signed URL has a signature in its query string, so Laravel Rust can verify that nobody changed the URL after you created it. Someone who changes the user ID in the link breaks its signature.

To create a signed URL, use `signed_route`:

```rust
use laravel::url;

let url = url::signed_route(newsletter::unsubscribe, user.id)?;
```

For a link that expires, use `temporary_signed_route`. Give it a span from now, or the [date](time.md) when it should expire:

```rust
use laravel::time::ToSpan;
use laravel::url;

let url = url::temporary_signed_route(invoices::download, 30.minutes(), invoice.id)?;
```

Laravel Rust signs URLs with your application's `APP_KEY`, so signing fails without one. Signing adds the `signature` and `expires` query parameters, so don't use those names for your own.

<a name="validating-signed-route-requests"></a>
### Validating signed route requests

To reject requests without a valid signature, assign the `ValidateSignature` [middleware](middleware.md#assigning-middleware-to-routes) to the route in your route file:

```rust
use laravel::http::middleware::ValidateSignature;

route.get("/unsubscribe/{user}", newsletter::unsubscribe).middleware(ValidateSignature::new());
```

You may also check the signature yourself in a handler, with the request's `has_valid_signature` method:

```rust
use laravel::prelude::*;

pub async fn unsubscribe(request: Request) -> laravel::Result<Redirect> {
    laravel::abort_unless(request.has_valid_signature(), 403)?;

    // Unsubscribe the user...

    Ok(Redirect::to("/"))
}
```

Some email providers add tracking parameters to links, which would break the signature. To let the middleware ignore them, list them with `ignore`:

```rust
ValidateSignature::new().ignore(["utm_source", "utm_campaign"])
```

To ignore parameters on every signed URL, list them in `APP_SIGNED_URL_IGNORE` instead. `has_valid_signature` ignores them too:

```ini
APP_SIGNED_URL_IGNORE=utm_source,utm_campaign,fbclid
```

> [!WARNING]
> Anyone may change ignored parameters, so don't trust their values.

If your application runs behind a load balancer that terminates TLS, [trust the load balancer](middleware.md#trusting-proxies). Otherwise, a URL signed for `https` fails its check, because the request appears to arrive over `http`.

<a name="responding-to-invalid-signed-routes"></a>
### Responding to invalid signed routes

A request with an invalid or expired signature gets a `403`. The error is `InvalidSignature::Expired` when a temporary link has run out, and `InvalidSignature::Incorrect` otherwise. To customize the response, such as to offer a fresh link, register a [renderer](errors.md#rendering-errors) in `src/app.rs`:

```rust
use laravel::url::InvalidSignature;

.with_exceptions(|exceptions, _| {
    exceptions.render(|invalid: &InvalidSignature, _request, status| {
        (*invalid == InvalidSignature::Expired).then_some((status, "This link has expired. Please request a new one."))
    });
})
```

<a name="outside-of-a-request"></a>
## Outside of a request

During a request, URLs start with the request's scheme and host. Outside of one, such as in a [queued job](queues.md) or a [console command](console.md), they start with your `APP_URL`. Set it to your application's public URL, so links in emails point to the right place:

```ini
APP_URL=https://example.com
```
