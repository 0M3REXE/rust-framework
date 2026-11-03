# Routing

- [Basic routing](#basic-routing)
    - [The default route files](#the-default-route-files)
    - [Available router methods](#available-router-methods)
    - [Redirect routes](#redirect-routes)
    - [View and Inertia routes](#view-and-inertia-routes)
- [Route parameters](#route-parameters)
    - [Optional parameters](#optional-parameters)
    - [Records in route parameters](#records-in-route-parameters)
- [Resource routes](#resource-routes)
    - [Register only some actions](#partial-resources)
    - [Nest a resource in its parent's module](#nested-resources)
    - [Mark a resource as single](#single-resources)
    - [Add middleware to some actions](#resource-middleware)
- [Routes are identified by their handlers](#routes-are-identified-by-their-handlers)
- [Route groups](#route-groups)
    - [Prefixes](#prefixes)
    - [Middleware](#middleware)
    - [Domain routing](#domain-routing)
    - [Head metadata](#head-metadata)
- [Fallback routes](#fallback-routes)
- [The health route](#the-health-route)
- [Static files](#static-files)
- [Form method spoofing](#form-method-spoofing)
- [Accessing the current route](#accessing-the-current-route)
- [CORS](#cors)
- [Checking your routes](#checking-your-routes)
- [Listing your routes](#listing-your-routes)

<a name="basic-routing"></a>
## Basic routing

Laravel Omega keeps routing short and readable, with one line per route and a plain async function to handle it. The most basic route pairs a URI with a handler:

```rust
use laravel::routing::Router;

pub fn routes(route: &mut Router) {
    route.get("/greeting", async || "Hello World");
}
```

A handler is an async function. Its arguments are extractors, such as the [request](requests.md), a [service](container.md), or [path parameters](#route-parameters), and its return value is a [response](responses.md). Most handlers live in [`src/http/handlers`](handlers.md):

```rust
use crate::http::handlers::users;

pub fn routes(route: &mut Router) {
    route.get("/users", users::index);
    route.get("/users/{user}", users::show);
    route.post("/users", users::store);
}
```

Trailing slashes don't matter, so `/users/` reaches the `/users` route. Write URIs as readable text. The router percent-encodes their static text the way browsers do, so `/café` matches `/caf%C3%A9`, and links use the encoded form. To match literal braces, write `{{` and `}}`, so `/{{draft}}` matches `/%7Bdraft%7D`.

<a name="the-default-route-files"></a>
### The default route files

A route file is a plain function that receives a `Router`. You register route files in `src/app.rs`:

```rust
Application::configure()
    .with_routing(|routing, _| {
        routing
            .web(routes::web::routes)
            .api(routes::api::routes);
    })
```

Routes registered with `web` run the `web` [middleware group](middleware.md#middleware-groups), which provides sessions, encrypted cookies, and [CSRF protection](csrf.md).

Routes registered with `api` are stateless and run the `api` middleware group. Laravel Omega prefixes their URIs with `/api`, so a route for `/users` responds to `/api/users`. To change the prefix, call `api_prefix`:

```rust
routing.api(routes::api::routes).api_prefix("/api/v1");
```

Routes registered with `routes` run neither group.

The closure's second argument is your application's final configuration, so you can register routes conditionally:

```rust
.with_routing(|routing, config| {
    routing.web(routes::web::routes);

    if config.app.debug {
        routing.web(routes::debug::routes);
    }
})
```

<a name="available-router-methods"></a>
### Available router methods

The router registers routes for the standard HTTP methods:

```rust
route.get(uri, handler);
route.post(uri, handler);
route.put(uri, handler);
route.patch(uri, handler);
route.delete(uri, handler);
route.options(uri, handler);
```

A `GET` route also responds to `HEAD`. To respond to several methods, use `on`. To respond to all of the methods above plus `HEAD`, use `any`:

```rust
use laravel::http::Method;

route.on(&[Method::GET, Method::POST], "/", handler);
route.any("/", handler);
```

<a name="redirect-routes"></a>
### Redirect routes

To redirect one URI to another, use `redirect` for a `302`, or `permanent_redirect` for a `301`:

```rust
route.redirect("/here", "/there");
route.permanent_redirect("/here", "/there");
```

The destination can use the route's parameters anywhere, with text around them. The router fills them in from the request and percent-encodes each value:

```rust
route.permanent_redirect("/posts/{post}", "/articles/{post}");
route.permanent_redirect("/p/{post}", "/posts/{post}.html");
route.redirect("/images/{name}/{size}", "/files/{name}-{size}.png");
route.permanent_redirect("/blog/{*slug}", "https://blog.example.com/{*slug}");
route.redirect("/tags/{tag}", "/search?tag={tag}");
```

So `/p/hello` redirects to `/posts/hello.html`, and `/blog/2026/hello` redirects to `https://blog.example.com/2026/hello`, because a wildcard keeps its slashes. In an absolute destination, only the path, query string, and fragment take parameters.

Write an [optional parameter](#optional-parameters) as `{name?}` in the destination too. When the request leaves it out, a placeholder that is a whole segment is dropped with its slash, and one within a segment or in the query string becomes empty:

```rust
route.permanent_redirect("/old/{page?}", "/posts/{page?}"); // /old to /posts, /old/2 to /posts/2
route.redirect("/archive/{year}/{month?}", "/archive?year={year}&month={month?}");
```

The application refuses to start if a destination's placeholder names a parameter the route doesn't have, or one that may have no value. Write a parameter that's optional in the route as `{name?}`. Don't fill in a segment after one that may be left out, as `/posts/{page?}/{post}` would for `/old/{post}/{page?}`. For a literal brace, write `{{` or `}}`.

<a name="view-and-inertia-routes"></a>
### View and Inertia routes

A route that only renders a [view](views.md) or an [Inertia](inertia.md) page doesn't need a handler. Use `view` with the view's name, or `inertia` with the page component:

```rust
route.view("/about", "about");
route.inertia("/pricing", "Pricing");
```

Both respond to `GET` and `HEAD`. The view receives only the data [shared with every view](views.md#sharing-data-with-all-views), and the page only your [shared props](inertia.md#shared-data). For more data, write a handler. Like redirect routes, these routes have no handler to [link to](#routes-are-identified-by-their-handlers), so link to them by their URI. `route:list` shows them as `view about` and `inertia Pricing`.

<a name="route-parameters"></a>
## Route parameters

To capture a segment of the URI, such as a user's ID, define a route parameter in braces:

```rust
route.get("/users/{user}", users::show);
route.get("/posts/{post}/comments/{comment}", comments::show);
```

Text can come before a parameter, so `/users/user-{id}` matches `/users/user-42`, but a parameter ends its segment. A route such as `/posts/{post}.html` fails at startup. Capture `/posts/{post}` instead, and strip `.html` from the value in your handler.

Handlers receive parameters with the `Params` extractor, as whatever type you choose:

```rust
use laravel::routing::Params;

pub async fn show(Params(id): Params<u64>) -> laravel::Result<Json<User>> {
    // ...
}

pub async fn show_comment(Params((post, comment)): Params<(u64, u64)>) -> String {
    format!("Comment {comment} on post {post}")
}
```

If a parameter doesn't parse into its type, such as `/users/taylor` for a `u64`, the request is a `404` and your handler never runs. A type that doesn't fit the route at all, such as two values for one parameter, or a struct field the route has no parameter for, is a bug that responds with a `500` naming the problem.

> [!NOTE]
> Use `Params`, not Axum's `Path`. `Path` reads only path parameters, doesn't understand optional ones, and rejects invalid values with a plain-text `400`.

A wildcard parameter, written `{*path}`, captures the rest of the URI, including its slashes:

```rust
route.get("/files/{*path}", files::show);
```

When several routes could match a URI, the most specific one wins, whatever order you register them in. A static segment beats a parameter, which beats a wildcard, so `/users/create` reaches a `/users/create` route even if `/users/{user}` was registered first.

<a name="optional-parameters"></a>
### Optional parameters

Add `?` to a parameter's name to make its segment optional:

```rust
route.get("/archive/{year?}/{month?}", archive::show);
```

This route matches `/archive`, `/archive/2026`, and `/archive/2026/10`. Optional parameters must be whole segments at the end of the URI.

Receive optional parameters in a struct with `Option` fields, and choose defaults in your handler:

```rust
use laravel::routing::Params;
use serde::Deserialize;

#[derive(Deserialize)]
pub struct ArchiveParams {
    year: Option<u16>,
    month: Option<u8>,
}

pub async fn show(Params(params): Params<ArchiveParams>) -> String {
    match params.year {
        Some(year) => format!("Archive for {year}, month {:?}", params.month),
        None => "All archives".to_owned(),
    }
}
```

Tuples work too, with an `Option` for each optional parameter: `Params<(u16, Option<u8>)>` on `/archive/{year}/{month?}` receives `(2026, None)` for `/archive/2026`. For a single optional parameter, use `Params<Option<T>>`. A missing value for a tuple element that isn't an `Option` is a `500`. Invalid values still return a `404`.

A route with optional parameters is one route for URL generation and `route:list`. Registering another route for one of its paths and the same method is an error at startup.

<a name="records-in-route-parameters"></a>
### Records in route parameters

When a parameter holds a record's key, such as the post's ID in `/posts/{post}`, implement `RouteModel` for the record's type. Then take `Bound<Post>` as a handler argument, and Laravel Omega finds the post before your handler runs:

```rust
use laravel::routing::{Bound, RouteModel};

impl RouteModel for Post {
    const PARAMETER: &'static str = "post";
    type Key = i64;

    async fn find(id: i64) -> laravel::Result<Option<Self>> {
        db::query!("SELECT * FROM posts WHERE id = {id}").select_one_as().await
    }
}

pub async fn show(Bound(post): Bound<Post>) -> String {
    post.title
}
```

`PARAMETER` names the route parameter that `Bound` reads. `Key` is the parameter's type, which parses as `Params` parses it. `Bound` derefs to the record. A key that doesn't parse, such as `/posts/first` for an `i64` key, and a key that `find` returns `None` for are both a `404`, and your handler doesn't run.

To find a record by another parameter, or outside a handler's arguments, call `request.model` with the parameter's name:

```rust
let post: Post = request.model("draft").await?;
```

A request finds each record once. `Bound`, `request.model`, and a form type's [`authorize`](validation.md#authorizing-the-request) share the record that the first of them finds, so [authorizing](authorization.md) a post and then handling it runs one query.

A [model](models.md#route-model-binding) implements `RouteModel` for you, and a handler takes it as an argument without `Bound`: `pub async fn show(post: Post)`.

<a name="resource-routes"></a>
## Resource routes

Most resources, such as photos, need routes to list, create, show, update, and delete them. Write a module of [handlers](handlers.md) named after those actions, and register the module with `resource!`:

```rust
use laravel::routing::{Router, resource};

use crate::http::handlers::photos;

pub fn routes(route: &mut Router) {
    resource!(photos);
}
```

Each public function in `photos` that has an action's name gets that action's route:

| Method | URI | Handler |
| --- | --- | --- |
| `GET` | `/photos` | `photos::index` |
| `GET` | `/photos/create` | `photos::create` |
| `POST` | `/photos` | `photos::store` |
| `GET` | `/photos/{photo}` | `photos::show` |
| `GET` | `/photos/{photo}/edit` | `photos::edit` |
| `PUT`, `PATCH` | `/photos/{photo}` | `photos::update` |
| `DELETE` | `/photos/{photo}` | `photos::destroy` |

A module without `create` or `edit`, such as an API module, gets only the other routes. `resource!` ignores the module's other functions, so register one such as `publish` yourself, with `route.post(..)`. The routes are ordinary routes: handlers take `Params<u64>` for the photo, and `url::route(photos::show, photo.id)` links to them.

`resource!` registers the routes on the variable named `route`, the name the route files and the skeleton's group closures already use.

The macro names the resource after the module's path, dropping everything up to the last `handlers` module and writing underscores as dashes. So `crate::http::handlers::photos` is `photos`, and `blog_posts` routes `/blog-posts/{blog_post}`. To choose the name yourself, call `.name("photos")`.

The parameter is the singular of the resource's name, so `photos` has `{photo}` and `categories` has `{category}`. To choose the parameter yourself, such as for an irregular plural, call `parameters`:

```rust
resource!(users).parameters([("users", "admin_user")]);   // /users/{admin_user}
```

Name a segment as its module or as its URI, such as `blog_posts` or `blog-posts`. If a name isn't one of the resource's segments, the application doesn't start.

If your handlers have other names, build the resource with `Resource::new()`. Its methods have the actions' names: `route.resource("photos", Resource::new().index(photos::list).show(photos::view))`.

<a name="partial-resources"></a>
### Register only some actions

To register some of a module's actions, list them like a `use` declaration. To leave a few out, call `except`:

```rust
resource!(invoices::{index, show});
resource!(photos).except([Action::Create, Action::Edit]);
```

A listed name that isn't an action fails to compile. So does a name listed twice.

<a name="nested-resources"></a>
### Nest a resource in its parent's module

A resource that belongs to another one, such as a photo's comments, lives in its parent's module, in `src/http/handlers/photos/comments.rs`. Its URIs start with the parent's URI:

```rust
resource!(photos::comments);
// GET /photos/{photo}/comments, GET /photos/{photo}/comments/{comment}, ...
```

Handlers receive both parameters, as `Params<(u64, u64)>`. If a comment's ID is enough to find the comment, call `shallow`. The routes for one comment then leave out the photo. Listing, creating, and storing keep it:

```rust
resource!(photos::comments).shallow();
// GET /photos/{photo}/comments, POST /photos/{photo}/comments,
// GET /comments/{comment}, DELETE /comments/{comment}
```

Each module after `handlers` adds a level of nesting, so `resource!(admin::users)` routes `/admin/{admin}/users`. If a folder such as `admin` only groups handlers, import the module inside it, and add the prefix with a group:

```rust
use crate::http::handlers::admin::users;

route.prefix("/admin").group(|route| {
    resource!(users);   // /admin/users, /admin/users/{user}, ...
});
```

If a nested resource's module isn't inside its parent's module, name it with dots: `resource!(replies).name("photos.comments.replies")`.

<a name="single-resources"></a>
### Mark a resource as single

Some resources exist only once, such as the signed-in user's profile, so their URIs don't name one. Call `single` on them. A single resource takes every action except `index`:

```rust
resource!(profile).single();
// GET /profile, GET /profile/edit, PUT and PATCH /profile

resource!(photos::thumbnail).single();
// GET /photos/{photo}/thumbnail/create, POST /photos/{photo}/thumbnail, ...
```

The application doesn't start if a single resource has an `index` action. It also doesn't start if a name passed to `.name(..)` isn't segments separated by dots.

<a name="resource-middleware"></a>
### Add middleware to some actions

`resource!` returns the resource's routes. Add [middleware](middleware.md) to all of them with `middleware`, or to some actions with `middleware_for`. To opt actions out of a group's middleware, call `without_middleware_for`:

```rust
use laravel::routing::Action;

route.middleware(authenticate).group(|route| {
    resource!(photos)
        .middleware(log_access)
        .middleware_for([Action::Store, Action::Update, Action::Destroy], ensure_verified)
        .without_middleware_for::<authenticate>([Action::Index, Action::Show]);
});
```

`without_middleware::<T>()` opts every action out.

<a name="routes-are-identified-by-their-handlers"></a>
## Routes are identified by their handlers

Routes don't have names. A route is identified by its handler:

```rust
let url = laravel::url::route(users::show, 1)?;          // http://localhost/users/1

Redirect::route(users::show, user.id)
```

When a route's URI changes, every link follows, and if you rename or remove its handler, every link to it fails to compile. Templates name the handler's path as `route:list` prints it, such as `{{ route("users::show", user) }}`. See [URL generation](urls.md).

<a name="route-groups"></a>
## Route groups

Route groups share attributes, such as middleware, across many routes.

<a name="prefixes"></a>
### Prefixes

`prefix` adds a URI prefix to each route in the group:

```rust
route.prefix("/admin").group(|route| {
    route.get("/users", admin::users::index);       // matches "/admin/users"
});
```

Groups nest, and their prefixes combine.

<a name="middleware"></a>
### Middleware

To assign [middleware](middleware.md) to every route in a group, call `middleware` before `group`. You can combine attributes:

```rust
route.prefix("/admin").middleware(EnsureAdmin).group(|route| {
    route.get("/", admin::dashboard);
    route.get("/reports", admin::reports);
});
```

You can assign middleware to a single route, too:

```rust
route.get("/profile", profile::show).middleware(Authenticate);
```

To keep a middleware from running on a group's routes, call `without_middleware` before `group`. It covers middleware from enclosing groups and the `web` and `api` groups, and nested groups inherit it. See [Excluding middleware](middleware.md#excluding-middleware).

<a name="domain-routing"></a>
### Domain routing

Use `domain` to restrict a group to a host. A domain can also capture host labels as parameters:

```rust
route.domain("admin.example.com").group(|route| {
    route.get("/dashboard", admin::dashboard);
});

route.domain("{account}.example.com").prefix("/admin").group(|route| {
    route.get("/users/{user}", users::show);
});
```

The second group matches `acme.example.com/admin/users/42`. Domain parameters come before path parameters in `Params` tuples. A [`Params` struct](#optional-parameters) reads them by name, such as fields `account: String` and `user: u64`. Middleware can read them with `request.route("account")`, and the matched pattern with `request.current_route().and_then(|route| route.domain())`. Domain matching follows these rules:

- Domain routes take precedence over routes without a domain, which are available on every trusted host. Among domain routes, the first registered wins, so register specific hosts before broader patterns.
- Patterns are a host without a scheme or port. Matching is case-insensitive, ignores the port, and respects trusted proxies. Captured labels are lowercase.
- Each parameter matches exactly one nonempty label, so `{account}.example.com` doesn't match `example.com` or `a.b.example.com`. Parameter names must be distinct across the domain and path.
- Nested groups inherit their domain, and calling `domain` again replaces it.

> [!WARNING]
> Domain routing doesn't change your [trusted hosts](middleware.md#trusting-hosts). When you serve domains outside your `APP_URL` and its subdomains, trust them too.

See [URL generation](urls.md#domain-parameters) for linking to domain routes.

<a name="head-metadata"></a>
### Head metadata

`with_head` gives a route or a group its [head metadata](head.md), such as its title:

```rust
use laravel::head::{Head, Robots};

route.get("/", welcome::show).with_head(Head::new().title("Welcome"));

route.with_head(Head::new().robots(Robots::None)).prefix("/admin").group(|route| {
    route.get("/dashboard", admin::dashboard).with_head(Head::new().title("Dashboard"));
});
```

A route's metadata wins over its groups', and a handler's `head::merge` wins over both.

<a name="fallback-routes"></a>
## Fallback routes

`fallback` defines a route that runs when no other route matches. Without one, unmatched requests render a "404" page:

```rust
route.fallback(pages::not_found);
```

A fallback in your web route file runs the `web` middleware group, like the file's other routes. The application skeleton's fallback, `async || laravel::abort(404)`, renders unknown pages with its Inertia [error page](errors.md#error-pages).

A fallback handles only URIs under its group's prefix and domain, so your API's fallback handles `/api/..` and your web fallback handles everything else. A fallback answers every method, not only `GET`. Fallbacks run after ordinary routes and [static files](#static-files), and `route:list` shows them at `{prefix}/{fallback}`.

Like any other route, a fallback can add [middleware](middleware.md#assigning-middleware-to-routes) or opt out of its group's. For example, a web fallback that skips request forgery protection answers a cross-site `POST` to an unknown URI with a `404` rather than a `419`:

```rust
use laravel::http::middleware::PreventRequestForgery;

route
    .fallback(async || laravel::abort(404))
    .without_middleware::<PreventRequestForgery>();
```

A fallback has no URL of its own, so [`url::route`](urls.md) doesn't link to its handler.

<a name="the-health-route"></a>
## The health route

The application skeleton answers health checks from load balancers and uptime monitors at `/up`, set in `src/app.rs`:

```rust
.with_routing(|routing, _| {
    routing
        .web(routes::web::routes)
        .api(routes::api::routes)
        .health("/up");
})
```

It responds with a `200` once your application has booted, and a `503` if it couldn't, such as when a provider's `boot` failed. It doesn't check your database or other dependencies on each request, so monitor those separately.

Services are built on first use, so a database that's down fails the requests that need it, not the health check. If a connection must succeed before the application serves requests, resolve its service while booting. A failed build then stops the process from serving:

```rust
Application::configure()
    .booted(async |app| {
        app.resolve::<Database>().await?;

        Ok(())
    })
```

Laravel Omega answers health checks before any middleware, including [trusted hosts](middleware.md#trusting-hosts), so probes by IP address work. It logs health checks at the `debug` level.

<a name="static-files"></a>
## Static files

Before a request reaches your fallback route, Laravel Omega serves a matching file from your `public` directory, if there is one.

A request that matches neither a route nor a file is a `404`. A request with the wrong method for a route is a `405`, with an `Allow` header listing the methods it takes. An `OPTIONS` request to a route that doesn't handle `OPTIONS` gets that `Allow` header with a `200`.

<a name="form-method-spoofing"></a>
## Form method spoofing

To call a `PUT`, `PATCH`, or `DELETE` route from an HTML form, add a hidden `_method` field. Laravel Omega uses its value as the request method:

```html
<form action="/posts/1" method="POST">
    <input type="hidden" name="_method" value="DELETE">
    <input type="hidden" name="_token" value="...">
</form>
```

`_method` also works in the query string, and JavaScript clients can send an `X-HTTP-Method-Override` header instead. Most JavaScript clients, including [Inertia](inertia.md), can send real `PUT`, `PATCH`, and `DELETE` requests. Laravel Omega spoofs only `POST` requests, and only into `PUT`, `PATCH`, or `DELETE`, so a spoofed request still gets a [CSRF](csrf.md) check.

> [!NOTE]
> Spoofing happens before routing, so in a form that uploads files, only the fields before the first file are read. Put `_method` before your file inputs.

<a name="accessing-the-current-route"></a>
## Accessing the current route

Middleware don't have extractors, so they read a domain or path parameter with `request.route("user")`. It returns `None` when the parameter is absent or no route has matched.

To parse a parameter as `Params` does, use `request.route_as::<u64>("user")?`. A value that doesn't parse returns a `404`. Reading a parameter that the route doesn't have returns a `500`, so read an [optional parameter](#optional-parameters) as an `Option`.

`current_route` returns the route that matched the request:

```rust
if let Some(route) = request.current_route() {
    route.uri();        // "/users/{user}"
    route.handler();    // "app::http::handlers::users::show"
    route.param("user");
}

if request.route_is(users::show) {
    // ...
}
```

Global middleware run before routing, so `current_route()` returns `None` there. Route middleware and handlers see the matched route.

<a name="cors"></a>
## CORS

Laravel Omega answers cross-origin resource sharing (CORS) preflight requests for you, using the `cors` section of your [configuration](configuration.md). By default, any origin can call routes under `api/*`, and no other routes.

A preflight is an `OPTIONS` request with an `Access-Control-Request-Method` header. Laravel Omega answers it before routing, whether or not a route handles `OPTIONS`. Any other `OPTIONS` request reaches your routes and gets CORS headers in its response, like other requests do.

To change who can call your application, set the section in a config file:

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

Browsers refuse wildcards when `credentials` is on, so "any" then echoes the requesting origin, method, and headers instead. A list containing `*` allows anything, too.

> [!NOTE]
> An origin pattern must match the whole origin, as if wrapped in `^` and `$`, so `example\.com` doesn't allow `https://example.com.attacker.dev`.

<a name="checking-your-routes"></a>
## Checking your routes

Laravel Omega checks every route when the application starts. If two routes share a method, domain, and URI, or the router can't tell two URIs apart, the application stops and lists every problem:

```text
the application's routes are invalid:
  - `GET /` is registered twice: by app::http::handlers::welcome::show and by app::http::handlers::home::index
```

Your tests create the application too, so a mistake in your routes fails your tests.

<a name="listing-your-routes"></a>
## Listing your routes

The `route:list` [console command](console.md) lists your application's routes:

```shell
cargo run -- route:list
```

Add `-v` to see each route's middleware, `--json` for machine-readable output, and `--path=admin` or `--handler=users` to filter the list. Each route shows its domain and its URI as you wrote it. In JSON, `domain` is `null` for routes that answer on any host.
