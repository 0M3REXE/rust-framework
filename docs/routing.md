# Routing

- [Basic Routing](#basic-routing)
    - [The Default Route Files](#the-default-route-files)
    - [Available Router Methods](#available-router-methods)
    - [Redirect Routes](#redirect-routes)
- [Route Parameters](#route-parameters)
- [Routes Are Identified by Their Handlers](#routes-are-identified-by-their-handlers)
- [Route Groups](#route-groups)
    - [Prefixes](#prefixes)
    - [Middleware](#middleware)
- [Fallback Routes](#fallback-routes)
- [The Health Route](#the-health-route)
- [Static Files](#static-files)
- [Form Method Spoofing](#form-method-spoofing)
- [Accessing the Current Route](#accessing-the-current-route)
- [CORS](#cors)
- [Checking Your Routes](#checking-your-routes)
- [Listing Your Routes](#listing-your-routes)

<a name="basic-routing"></a>
## Basic Routing

The most basic Laravel Omega route accepts a URI and a handler, providing a very simple and expressive way of defining routes and behavior:

```rust
use laravel::routing::Router;

pub fn routes(route: &mut Router) {
    route.get("/greeting", || async { "Hello World" });
}
```

A handler is an async function, whose arguments are extractors (such as the [request](requests.md), a [service](container.md) or the [session](session.md)) and whose return value is a [response](responses.md). Most handlers live in [`src/http/handlers`](handlers.md):

```rust
use crate::http::handlers::users;

pub fn routes(route: &mut Router) {
    route.get("/users", users::index);
    route.get("/users/{user}", users::show);
    route.post("/users", users::store);
}
```

A trailing slash doesn't matter: `/users/` reaches the `/users` route, as in PHP Laravel.

<a name="the-default-route-files"></a>
### The Default Route Files

Route files are plain functions that receive a `Router`. They're registered in `src/app.rs`:

```rust
Application::configure()
    .with_routing(|routing, _| {
        routing
            .web(routes::web::routes)
            .api(routes::api::routes);
    })
```

Routes registered with `web` run the `web` [middleware group](middleware.md#middleware-groups), which provides features like sessions, encrypted cookies and [CSRF protection](csrf.md). Most of your application's pages are defined here.

Routes registered with `api` are stateless and run the `api` middleware group. Their URIs are prefixed with `/api` automatically, so a route for `/users` responds to `/api/users`. You may change the prefix with `api_prefix`:

```rust
routing.api(routes::api::routes).api_prefix("/api/v1");
```

Routes registered with `routes` run neither group.

The closure's second argument is your application's final configuration, so you may register routes only when they're enabled:

```rust
.with_routing(|routing, config| {
    routing.web(routes::web::routes);

    if config.app.debug {
        routing.web(routes::debug::routes);
    }
})
```

<a name="available-router-methods"></a>
### Available Router Methods

The router allows you to register routes that respond to any HTTP verb:

```rust
route.get(uri, handler);
route.post(uri, handler);
route.put(uri, handler);
route.patch(uri, handler);
route.delete(uri, handler);
route.options(uri, handler);
```

A `GET` route responds to `HEAD` requests too. Sometimes you may need to register a route that responds to multiple HTTP verbs. You may do so using the `on` method. Or, you may even register a route that responds to all HTTP verbs using the `any` method:

```rust
use laravel::http::Method;

route.on(&[Method::GET, Method::POST], "/", handler);
route.any("/", handler);
```

<a name="redirect-routes"></a>
### Redirect Routes

If you are defining a route that redirects to another URI, you may use the `redirect` method. It provides a convenient shortcut so that you do not have to define a full route or handler for performing a simple redirect:

```rust
route.redirect("/here", "/there");
```

By default, it returns a `302` status code. To redirect permanently, with a `301`, use `permanent_redirect`:

```rust
route.permanent_redirect("/here", "/there");
```

The destination may use the route's parameters, which are filled in from the request:

```rust
route.permanent_redirect("/posts/{post}", "/articles/{post}");
```

<a name="route-parameters"></a>
## Route Parameters

Sometimes you will need to capture segments of the URI within your route. For example, you may need to capture a user's ID from the URL. You may do so by defining route parameters, in braces:

```rust
route.get("/users/{user}", users::show);
route.get("/posts/{post}/comments/{comment}", comments::show);
```

Handlers receive them with the `Path` extractor, typed however you like:

```rust
use laravel::routing::Path;

pub async fn show(Path(id): Path<u64>) -> laravel::Result<Json<User>> {
    // ...
}

pub async fn show_comment(Path((post, comment)): Path<(u64, u64)>) -> String {
    format!("Comment {comment} on post {post}")
}
```

If a parameter doesn't parse into its type, such as `/users/taylor` for a `u64`, there's no such page, so the request is a `404` before your handler runs, as when a route's `where` constraint doesn't match in PHP Laravel. Laravel Omega's `Path` is Axum's, with Laravel Omega's errors; Axum's own works too, but rejects with a plain-text `400`.

A wildcard parameter, written `{*path}`, captures the rest of the URI, slashes and all:

```rust
route.get("/files/{*path}", files::show);
```

Middleware, which don't have extractors, can read a parameter from the request with `request.route_param("user")`.

<a name="routes-are-identified-by-their-handlers"></a>
## Routes Are Identified by Their Handlers

In PHP Laravel, you give a route a name, and generate URLs to it by that name. Laravel Omega routes don't have names. Instead, **a route is identified by its handler**:

```rust
let url = laravel::route(users::show, 1)?;          // http://localhost/users/1

Redirect::route(users::show, user.id)
```

This means there's nothing to keep in sync: when a route's URI changes, every link to it follows, and if you rename or remove its handler, every link to it fails to compile. See [URL Generation](urls.md) for the details.

<a name="route-groups"></a>
## Route Groups

Route groups allow you to share route attributes, such as middleware, across a large number of routes without needing to define those attributes on each individual route.

<a name="prefixes"></a>
### Prefixes

The `prefix` method prefixes each route in the group with a given URI:

```rust
route.prefix("/admin").group(|route| {
    route.get("/users", admin::users::index);       // matches "/admin/users"
});
```

Groups nest, and their prefixes combine.

<a name="middleware"></a>
### Middleware

To assign [middleware](middleware.md) to all routes within a group, use the `middleware` method before defining the group. Attributes can be combined:

```rust
route.prefix("/admin").middleware(EnsureAdmin).group(|route| {
    route.get("/", admin::dashboard);
    route.get("/reports", admin::reports);
});
```

Middleware can be assigned to a single route, too:

```rust
route.get("/profile", profile::show).middleware(Authenticate);
```

<a name="fallback-routes"></a>
## Fallback Routes

Using the `fallback` method, you may define a route that will be executed when no other route matches the incoming request. Typically, unhandled requests automatically render a "404" page:

```rust
route.fallback(pages::not_found);
```

A fallback route in your web route file runs the `web` middleware group, like the file's other routes. The application skeleton uses that to render unknown pages as its Inertia [error page](errors.md#error-pages):

```rust
route.fallback(|| async { laravel::abort(404) });
```

In a group with a prefix, a fallback handles only the URIs under it, so your API's fallback handles `/api/..`, and your web routes' fallback everything else. `route:list` lists fallbacks at `{prefix}/{fallback}`. Unlike PHP Laravel's, which answer `GET` requests only, a fallback answers every method.

<a name="the-health-route"></a>
## The Health Route

Load balancers, container orchestrators and uptime monitors check that your application is up by requesting a health route. The application skeleton answers one at `/up`, set in `src/app.rs`:

```rust
.with_routing(|routing, _| {
    routing
        .web(routes::web::routes)
        .api(routes::api::routes)
        .health("/up");
})
```

It responds `200` once your application has booted, and `503` if it couldn't, such as when a provider's `boot` failed.

The health route is deliberately shallow: it doesn't check your database or other services. If it did, a database outage would fail every instance's check at once, and your load balancer would take them all out of rotation, turning a partial outage into a total one, with nowhere better to send the traffic. Use it as a readiness probe, and point liveness probes at it too, since it never fails for reasons a restart wouldn't fix.

To stop a deploy that can't reach its database, check it when your application boots instead. Connect in the database's [singleton factory](container.md#singletons): a factory that fails stops the application before it starts serving, so the new version never takes traffic and the old one keeps serving:

```rust
app.singleton(|app| async move {
    let url = &app.config().section::<DatabaseConfig>().url;

    Database::connect(url).await
});
```

Checks of your dependencies that should alert someone, rather than steer traffic, belong in your uptime monitoring.

The kernel answers health checks itself, before any middleware. Load balancers often probe by IP address, which [trusted hosts](middleware.md#trusting-hosts) would reject, and their probes don't need sessions or cookies. They're also logged at the `debug` level rather than `info`, so a probe every few seconds doesn't drown out your requests.

<a name="static-files"></a>
## Static Files

Before a request reaches your fallback route, Laravel Omega looks for a matching file in your `public` directory, and serves it if there is one. That's where your images, favicon and built assets live. A request that matches neither a route nor a file is a `404`, and a request with the wrong method for a route is a `405`, with an `Allow` header listing the methods it takes. An `OPTIONS` request for a route that doesn't handle `OPTIONS` itself gets that `Allow` header with a `200`, as in PHP Laravel.

<a name="form-method-spoofing"></a>
## Form Method Spoofing

HTML forms do not support `PUT`, `PATCH`, or `DELETE` actions. So, when defining `PUT`, `PATCH`, or `DELETE` routes that are called from an HTML form, you will need to add a hidden `_method` field to the form. The value sent with the `_method` field will be used as the HTTP request method:

```html
<form action="/posts/1" method="POST">
    <input type="hidden" name="_method" value="DELETE">
    <input type="hidden" name="_token" value="...">
</form>
```

JavaScript clients may send an `X-HTTP-Method-Override` header instead. Only `POST` requests are spoofed, and only into `PUT`, `PATCH` or `DELETE`, so a spoofed request is still checked for [CSRF](csrf.md). The `_method` field works in forms that upload files too, and in the query string. [Inertia](inertia.md) sends real `PUT`, `PATCH` and `DELETE` requests, so it doesn't need any of this, except to upload files, which browsers only send with `POST`: Inertia's `forceFormData` and `_method: 'put'` do exactly that. Method spoofing runs before routing, so in a form that uploads files, it only reads the fields before the first file, and leaves the upload for your route. Put `_method` before your file inputs, as `@method` usually is in PHP Laravel.

<a name="accessing-the-current-route"></a>
## Accessing the Current Route

The route that matched the request is available from the request, which is handy in middleware:

```rust
if let Some(route) = request.route() {
    route.uri();        // "/users/{user}"
    route.handler();    // "app::http::handlers::users::show"
    route.param("user");
}

if request.route_is(users::show) {
    // ...
}
```

<a name="cors"></a>
## CORS

Laravel Omega answers cross-origin resource sharing (CORS) `OPTIONS` requests for you, with the values in the `cors` section of your [configuration](configuration.md). By default, any origin may call your API routes, the ones under `api/*`, and nothing else.

To change who may call your application, set the section in a config file:

```rust
use laravel::config::cors::Allowed;

pub fn configure(config: &mut Config, env: &Env) {
    config.cors.paths = vec!["api/*".to_owned(), "webhooks/*".to_owned()];
    config.cors.origins = Allowed::only(["https://app.example.com"]);
    config.cors.credentials = true;
}
```

| Field | What it allows | Default |
| --- | --- | --- |
| `paths` | The paths that answer cross-origin requests, where `*` is a wildcard | `api/*` |
| `origins` | The origins that may call your application, where `*` is a wildcard: `https://*.example.com` | any |
| `origin_patterns` | Regular expressions for other origins that may call it: `OriginPattern::new(r"https://pr-\d+\.preview\.dev")` | none |
| `methods` | The methods they may use | any |
| `headers` | The request headers they may send | any |
| `exposed_headers` | The response headers their JavaScript may read | none |
| `max_age` | How long browsers may cache a preflight's answer | none |
| `credentials` | Whether requests may carry cookies | `false` |

With `credentials` on, browsers refuse a wildcard, so "any" allows the requesting origin, method and headers instead.

An origin pattern must match the whole origin, as if it began with `^` and ended with `$`. PHP Laravel's match anywhere unless they say otherwise, so there, one written as `example\.com` also allows `https://example.com.attacker.dev`.

<a name="checking-your-routes"></a>
## Checking Your Routes

Laravel Omega checks every route when the application starts. Two routes for the same method and URI, or URIs the router can't tell apart, stop the application with a message listing every problem at once, like a compile error:

```text
The application's routes are invalid:
  - `GET /` is registered twice: by app::http::handlers::welcome::show and by app::http::handlers::home::index
```

Since your tests create the application too, a mistake in your routes fails your tests right away.

<a name="listing-your-routes"></a>
## Listing Your Routes

The `route:list` [console command](console.md) provides an overview of all of the routes defined by your application:

```shell
cargo run -- route:list
```

Add `-v` to see each route's middleware, `--json` for machine-readable output, and `--path=admin` or `--handler=users` to filter the list.
