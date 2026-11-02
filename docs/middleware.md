# Middleware

- [Introduction](#introduction)
- [Defining middleware](#defining-middleware)
    - [Middleware arguments](#middleware-arguments)
    - [Middleware and responses](#middleware-and-responses)
    - [Middleware are types](#middleware-are-types)
- [Registering middleware](#registering-middleware)
    - [Global middleware](#global-middleware)
    - [Assigning middleware to routes](#assigning-middleware-to-routes)
    - [Middleware groups](#middleware-groups)
    - [Excluding middleware](#excluding-middleware)
    - [Ordering](#ordering)
- [Middleware parameters](#middleware-parameters)
- [Tower layers](#tower-layers)
- [Laravel Omega's default middleware](#laravels-default-middleware)
    - [Customizing the defaults](#customizing-the-defaults)
    - [Trusting proxies](#trusting-proxies)
    - [Trusting hosts](#trusting-hosts)
- [Limits](#limits)
    - [Body size](#body-size)
    - [Timeouts](#timeouts)
- [Rate limiting](#rate-limiting)
- [Cache headers](#cache-headers)

<a name="introduction"></a>
## Introduction

Middleware inspect and filter the HTTP requests that enter your application, such as turning guests away before they reach your handler. Laravel Omega's sessions, encrypted cookies, and CSRF protection are all middleware, and you can write your own as a single async function.

<a name="defining-middleware"></a>
## Defining middleware

A middleware is an async function marked with `#[middleware]`. It receives the request and `next`, the rest of the application, and returns the response:

```rust
use laravel::http::{Next, Request, Response, middleware};

#[middleware]
pub async fn ensure_token_is_valid(request: Request, next: Next) -> laravel::Result<Response> {
    if request.header("x-api-token") != Some("my-secret-token") {
        laravel::abort!(403);
    }

    Ok(next.run(request).await)
}
```

If the token doesn't match, the middleware aborts with a [rendered](errors.md) `403`. Otherwise, `next.run(request)` passes the request deeper into the application. A middleware that never fails can return `Response` instead of `laravel::Result<Response>`.

> [!NOTE]
> This example only reads a header. To inspect body input in middleware, [load it first](requests.md#input-in-middleware).

<a name="middleware-arguments"></a>
### Middleware arguments

A middleware can ask for [services](container.md), [config sections](configuration.md#your-own-config-sections), [route parameters](routing.md#route-parameters), or extractors of your own, the same way a handler does. Put these arguments before `request`. Laravel Omega extracts them from each request, then calls the middleware:

```rust
use laravel::container::Inject;

#[middleware]
pub async fn check_maintenance(maintenance: Inject<Maintenance>, request: Request, next: Next) -> laravel::Result<Response> {
    laravel::abort_if(maintenance.is_down(), 503)?;

    Ok(next.run(request).await)
}
```

If Laravel Omega can't extract an argument, such as a service that isn't registered, the middleware doesn't run, and the response is that error. Only route middleware can take route parameters, because global middleware run before routing.

<a name="middleware-and-responses"></a>
### Middleware and responses

A middleware can also do its work after the handler runs. This one measures how long handling took and adds a `Server-Timing` header to the response:

```rust
use std::time::Instant;
use laravel::http::HeaderValue;

#[middleware]
pub async fn add_server_timing(request: Request, next: Next) -> laravel::Result<Response> {
    let started = Instant::now();

    let mut response = next.run(request).await;

    let timing = format!("app;dur={}", started.elapsed().as_millis());
    response.headers_mut().insert("server-timing", HeaderValue::try_from(timing)?);

    Ok(response)
}
```

<a name="middleware-are-types"></a>
### Middleware are types

`#[middleware]` turns the function into a type of the same name. You attach `ensure_token_is_valid` by that name and also [exclude](#excluding-middleware) it by that name, as in `without_middleware::<ensure_token_is_valid>()`. `route:list -v` lists it by its path.

A middleware can also be a struct that implements the `Middleware` trait. Its `handle` method works the same way as a `#[middleware]` function:

```rust
use laravel::http::Middleware;

pub struct EnsureTokenIsValid;

impl Middleware for EnsureTokenIsValid {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        // ...
        Ok(next.run(request).await)
    }
}
```

<a name="registering-middleware"></a>
## Registering middleware

<a name="global-middleware"></a>
### Global middleware

To run a middleware on every HTTP request to your application, append it to the global middleware in `src/app.rs`. Global middleware run before routing, and [health checks](routing.md#the-health-route) skip them:

```rust
Application::configure()
    .with_middleware(|middleware, _| {
        middleware.append(ensure_token_is_valid);
    })
```

`append` adds the middleware to the end of the global middleware, and `prepend` adds it to the beginning. The closure's second argument is your application's final configuration, so you can add a middleware only when your configuration enables it:

```rust
.with_middleware(|middleware, config| {
    if config.app.debug {
        middleware.append(Debugbar);
    }
})
```

<a name="assigning-middleware-to-routes"></a>
### Assigning middleware to routes

To assign middleware to specific routes, call `middleware` on the route or on a [route group](routing.md#route-groups):

```rust
route.get("/profile", profile::show).middleware(Authenticate);

route.middleware(Authenticate).group(|route| {
    route.get("/settings", settings::show);
});
```

To assign several middleware at once, pass a tuple:

```rust
route.get("/admin", admin::dashboard).middleware((Authenticate, EnsureAdmin));
```

<a name="middleware-groups"></a>
### Middleware groups

A `MiddlewareGroup` bundles several middleware into one ordinary value. Build it in any function and attach it anywhere middleware go:

```rust
use laravel::http::MiddlewareGroup;

pub fn admin() -> MiddlewareGroup {
    MiddlewareGroup::new().with(Authenticate).with(EnsureAdmin)
}

route.prefix("/admin").middleware(admin()).group(|route| {
    // ...
});
```

Laravel Omega has two groups of its own, `web` and `api`, which run for the routes in your web and API route files. Add to them in `src/app.rs`:

```rust
.with_middleware(|middleware, _| {
    middleware.web(|web| {
        web.append(inertia::middleware(HandleInertiaRequests));
    });

    middleware.api(|api| {
        api.prepend(ensure_token_is_valid);
    });
})
```

<a name="excluding-middleware"></a>
### Excluding middleware

To keep a middleware that a group assigns from running on one route, use `without_middleware`. It also works for middleware from the `web` and `api` groups:

```rust
use laravel::http::middleware::PreventRequestForgery;

route
    .post("/webhooks/stripe", webhooks::stripe)
    .without_middleware::<PreventRequestForgery>();
```

To exclude a middleware from every route in a group, call `without_middleware` before `group`. The exclusion also applies to nested groups and to view, Inertia, and resource routes:

```rust
use laravel::http::middleware::PreventRequestForgery;

route.prefix("/webhooks").without_middleware::<PreventRequestForgery>().group(|route| {
    route.post("/stripe", webhooks::stripe);
    route.post("/github", webhooks::github);
});
```

<a name="ordering"></a>
### Ordering

Global middleware run first, then the route file's group, `web` or `api`, and then the route's own middleware. Within each of these, middleware run in the order you added them. On the way back out, they see the response in reverse order. Global middleware run before routing, so they can change how a request is routed, such as by [spoofing](routing.md#form-method-spoofing) a form's method. They also run for requests that match no route.

<a name="middleware-parameters"></a>
## Middleware parameters

Some middleware need a value from the route that uses them, such as the role a user must have. Put these parameters after `next`:

```rust
#[middleware]
pub async fn ensure_role(request: Request, next: Next, role: Role) -> laravel::Result<Response> {
    laravel::abort_unless(current_user(&request).has_role(role), 403)?;

    Ok(next.run(request).await)
}
```

Pass the parameters when you attach the middleware:

```rust
route.put("/posts/{post}", posts::update).middleware(ensure_role(Role::Editor));
route.delete("/posts/{post}", posts::destroy).middleware(ensure_role(Role::Admin));
```

Each request gets its own clone of the parameters, so their types must implement `Clone`. To [exclude](#excluding-middleware) the middleware from a route, name it without its parameters: `without_middleware::<ensure_role>()`.

A middleware can take both [extracted arguments](#middleware-arguments) and parameters. Arguments before `request` come from the request. Arguments after `next` come from the route, in the order you declare them. Here, `users` comes from the container for each request, and `role` comes from `ensure_role(Role::Editor)` in the route file:

```rust
#[middleware]
pub async fn ensure_role(users: Inject<Users>, request: Request, next: Next, role: Role) -> laravel::Result<Response> {
    laravel::abort_unless(users.has_role(&request, role), 403)?;

    Ok(next.run(request).await)
}
```

<a name="tower-layers"></a>
## Tower layers

Laravel Omega is built on Axum, so any Tower layer can be a middleware. Wrap it with `layer`:

```rust
use laravel::http::layer;
use tower_http::compression::CompressionLayer;

middleware.append(layer(CompressionLayer::new()));
```

A wrapped layer keeps its own type, so `middleware.remove::<CompressionLayer>()` removes it.

<a name="laravels-default-middleware"></a>
## Laravel Omega's default middleware

Laravel Omega sets up the middleware most applications need, so sessions, cookies, and CSRF protection work from the first request:

| Middleware | Where | What it does |
| --- | --- | --- |
| Trusted proxies | Before all others | Removes `X-Forwarded-*` headers unless the request came through a [trusted proxy](#trusting-proxies). |
| `TrustHosts` | Global | Rejects requests for hosts your application doesn't serve. See [Trusting hosts](#trusting-hosts). |
| `HandleCors` | Global | Answers cross-origin requests to your API. See [CORS](routing.md#cors). |
| `SpoofMethods` | Global | Lets HTML forms send `PUT`, `PATCH`, and `DELETE`. See [Form method spoofing](routing.md#form-method-spoofing). |
| `TrimStrings` | Global | Trims whitespace from string input, except passwords. |
| `ConvertEmptyStringsToNull` | Global | Turns empty string input into `null`. |
| `EncryptCookies` | `web` | Encrypts the cookies you set and decrypts them when they come back. See [Cookies](cookies.md). |
| `StartSession` | `web` | Loads the [session](session.md) before the request and saves it after. |
| `PreventRequestForgery` | `web` | Rejects cross-site requests that change state. See [CSRF protection](csrf.md). |

`TrimStrings` and `ConvertEmptyStringsToNull` are built on [`transform_input`](requests.md#transforming-input), so you can write your own input middleware the same way.

<a name="customizing-the-defaults"></a>
### Customizing the defaults

You can replace a default middleware with one configured differently, or remove it. `replace` and `remove` both search the global middleware and the `web` and `api` groups, and a replacement keeps the original's position:

```rust
use laravel::http::middleware::{ConvertEmptyStringsToNull, PreventRequestForgery, TrimStrings};

.with_middleware(|middleware, _| {
    middleware.replace(PreventRequestForgery::new().except(["webhooks/*"]));
    middleware.replace(TrimStrings::except(["secret"]));
    middleware.remove::<ConvertEmptyStringsToNull>();
})
```

Your `with_middleware` closure runs after every [service provider](providers.md) adds its middleware, so it can also remove a package's middleware.

<a name="trusting-proxies"></a>
### Trusting proxies

A load balancer that terminates TLS describes the original request in `X-Forwarded-*` headers. Any client can send those headers, so Laravel Omega ignores them unless the request came through a proxy you trust:

```rust
.with_middleware(|middleware, _| {
    middleware.trust_proxies(["10.0.0.0/8"]);
})
```

A trusted proxy is an IP address or a network, and `trust_proxies` panics on any other entry. For a list you don't control, such as one read from the environment, use `try_trust_proxies`. It returns an `InvalidProxy` error instead and keeps the proxies you trusted before. If you don't know your load balancer's address, trust every proxy with `"*"`. The client's IP address is then the first one in `X-Forwarded-For`, even behind a chain of proxies.

> [!WARNING]
> Trust `"*"` only when your load balancer replaces any `X-Forwarded-For` header the client sent. Otherwise, the first address is whatever the client claims.

On [Laravel Cloud](https://cloud.laravel.com), you don't need to configure anything. Laravel Cloud sets `LARAVEL_CLOUD=1`, and unless you list proxies yourself, Laravel Omega trusts every proxy there.

<a name="trusting-hosts"></a>
### Trusting hosts

Laravel Omega builds absolute URLs, such as password reset links, from the request's host, so a forged `Host` header could point those links at another site. In production, Laravel Omega answers only requests for the host in your `APP_URL` and its subdomains. Other hosts get a `400 Bad Request` response. In the `local` and `testing` environments, Laravel Omega doesn't check hosts, so you can reach your application at any host.

If your application also serves other hosts, list them. In the list, `*.example.com` means every subdomain of `example.com`:

```rust
.with_middleware(|middleware, _| {
    middleware.trust_hosts(["example.com", "*.example.com", "example.org"]);
})
```

<a name="limits"></a>
## Limits

Every route limits how large a request's body can be and how long handling the request can take. Each limit is a middleware that you can set globally, on a group, or on a single route, and the one closest to the route wins.

<a name="body-size"></a>
### Body size

A body read into memory, such as JSON, a URL-encoded form, or a raw body, can be up to 2 MB. A multipart form, whose files stream to disk, can be up to 16 MB. A larger body gets a `413 Payload Too Large` response, whether the application reads it as [input](requests.md#input) or through an extractor such as `Json`.

`LimitBody` sets the limit for bodies read into memory, and `LimitUploads` sets the limit for multipart forms. A multipart form's text fields are read into memory, so together they're held to `LimitBody` as well:

```rust
use laravel::http::middleware::{LimitBody, LimitUploads};

route.post("/videos", videos::store).middleware(LimitUploads::megabytes(500));
route.post("/imports", imports::store).middleware(LimitBody::megabytes(10));
```

Both have `bytes(..)` for an exact size and `none()` to remove the limit, such as for a route that streams its body itself. Every route has a 2 MB `LimitBody` and a 16 MB `LimitUploads` unless you set others. To change them for every route, append them to the global middleware in `src/app.rs`:

```rust
.with_middleware(|middleware, _| {
    middleware
        .append(LimitBody::megabytes(8))
        .append(LimitUploads::megabytes(64));
})
```

A limit's position among the middleware doesn't matter. A route's limit applies to everything that reads its body, including group middleware such as `PreventRequestForgery`. Global middleware run before routing, so they know only the global limit.

<a name="timeouts"></a>
### Timeouts

Handling a request can take up to 30 seconds. A slower request gets a `503 Service Unavailable` response, and Laravel Omega reports it as a `TimedOut` failure. To give a route more time, set a `Timeout`:

```rust
use laravel::http::middleware::Timeout;
use laravel::time::ToSpan;

route.get("/reports/export", reports::export).middleware(Timeout::after(2.minutes()));
```

`Timeout::none()` removes the limit, such as for a long poll. The timeout stops applying once your handler returns, so a [streamed response](responses.md#streamed-responses) can keep streaming past it.

<a name="rate-limiting"></a>
## Rate limiting

To limit how many requests each client can make to a route, add a `Throttle`. It counts each logged-in user by type and ID, and each guest by IP address, and answers requests over the limit with a `429 Too Many Requests`:

```rust
use laravel::http::middleware::Throttle;
use laravel::rate_limit::Limit;

route.post("/messages", messages::store).middleware(Throttle::new(Limit::per_minute(60)));
```

[Rate limiting](rate-limiting.md) covers several limits, limits for every client, limits chosen for each request, and the response headers.

<a name="cache-headers"></a>
## Cache headers

To let browsers and CDNs cache a route's responses, add `CacheHeaders` to the route or a group. It offers the `Cache-Control` directives `public`, `private`, `no_cache`, `no_store`, `must_revalidate`, `immutable`, `max_age`, and `s_maxage`. With `etag`, each response gets an `ETag` of its contents, and a client that already has those contents gets a `304 Not Modified` response without the body:

```rust
use laravel::http::middleware::CacheHeaders;
use laravel::time::ToSpan;

route
    .get("/pricing", pages::pricing)
    .middleware(CacheHeaders::new().public().max_age(5.minutes()).etag());
```

If you call `public` and `private`, or `max_age` or `s_maxage` more than once, the last call wins. `CacheHeaders` changes only successful responses to `GET` and `HEAD` requests, so error pages are never cached. A `Cache-Control` header that your handler sets wins. `CacheHeaders` adds an `ETag` only to a complete `200` response of up to 1 MB, such as a view, JSON, or an [Inertia](inertia.md) page. It leaves streams and files alone.

> [!WARNING]
> The `web` group sets cookies, such as the session cookie, on its responses, and shared caches shouldn't keep a response that sets cookies. Use `public` only on routes outside the `web` group, such as your API's.
