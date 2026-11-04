# Routing

- [Basic routing](#basic-routing)
    - [The default route files](#the-default-route-files)
    - [Available router methods](#available-router-methods)
    - [Redirect routes](#redirect-routes)
    - [View and Inertia routes](#view-and-inertia-routes)
    - [Listing your routes](#listing-your-routes)
- [Route parameters](#route-parameters)
    - [Optional parameters](#optional-parameters)
    - [Records in route parameters](#records-in-route-parameters)
- [Routes are identified by their handlers](#routes-are-identified-by-their-handlers)
- [Route groups](#route-groups)
    - [Prefixes](#prefixes)
    - [Middleware](#middleware)
    - [Domain routing](#domain-routing)
    - [Head metadata](#head-metadata)
- [Resource routes](#resource-routes)
    - [Register only some actions](#partial-resources)
    - [Nest a resource in its parent's module](#nested-resources)
    - [Mark a resource as single](#single-resources)
    - [Add middleware to some actions](#resource-middleware)
- [Fallback routes](#fallback-routes)
- [Form method spoofing](#form-method-spoofing)
- [Accessing the current route](#accessing-the-current-route)
- [CORS](#cors)
- [The health route](#the-health-route)

<a name="basic-routing"></a>
## Basic routing

Routes map each URI your application answers to the async function that handles it. Each route is one line, so a route file reads as a table of contents for your application. The most basic route pairs a URI with a closure:

```rust
use laravel::prelude::*;

pub fn routes(route: &mut Router) {
    route.get("/greeting", async || "Hello World");
}
```

Most routes point at a [handler](handlers.md) in `src/http/handlers` instead. A handler's arguments are extractors, such as the [request](requests.md), a [service](container.md), or [route parameters](#route-parameters), and its return value is a [response](responses.md):

```rust
use crate::http::handlers::users;

pub fn routes(route: &mut Router) {
    route.get("/users", users::index);
    route.get("/users/{user}", users::show);
    route.post("/users", users::store);
}
```

Trailing slashes don't matter, so `/users/` reaches the `/users` route.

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

Most routes belong in `routes::web`. Routes registered with `web` run the `web` [middleware group](middleware.md#middleware-groups), which provides sessions, encrypted cookies, and [CSRF protection](csrf.md).

Routes registered with `api` are stateless and run the `api` middleware group. Laravel Rust prefixes their URIs with `/api`, so a route for `/users` responds to `/api/users`. You may change the prefix with `api_prefix`:

```rust
routing.api(routes::api::routes).api_prefix("/api/v1");
```

Routes registered with `routes` run neither group.

The closure's second argument is your application's configuration, so you may register some routes only in some environments:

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

The router registers routes for each HTTP method:

```rust
route.get(uri, handler);
route.post(uri, handler);
route.put(uri, handler);
route.patch(uri, handler);
route.delete(uri, handler);
route.options(uri, handler);
```

A `GET` route also responds to `HEAD`. To respond to several methods, use `on`. To respond to every method, use `any`:

```rust
use laravel::http::Method;

route.on(&[Method::GET, Method::POST], "/search", search::show);
route.any("/webhooks/stripe", webhooks::stripe);
```

<a name="redirect-routes"></a>
### Redirect routes

To redirect one URI to another, use `redirect` for a `302`, or `permanent_redirect` for a `301`:

```rust
route.redirect("/here", "/there");
route.permanent_redirect("/here", "/there");
```

The destination may use the route's parameters, so an old URL can keep working after you rename it:

```rust
route.permanent_redirect("/posts/{post}", "/articles/{post}");
route.permanent_redirect("/blog/{*slug}", "https://blog.example.com/{*slug}");
```

<a name="view-and-inertia-routes"></a>
### View and Inertia routes

A route that only renders a [view](views.md) or an [Inertia](inertia.md) page doesn't need a handler. Use `view` with the view's name, or `inertia` with the page component:

```rust
route.view("/about", "about");
route.inertia("/pricing", "Pricing");
```

The view receives only the data [shared with every view](views.md#sharing-data-with-all-views), and the page only your [shared props](inertia.md#shared-data). For more data, write a handler. These routes and redirect routes have no handler to [link to](#routes-are-identified-by-their-handlers), so link to them by their URI.

<a name="listing-your-routes"></a>
### Listing your routes

The `route:list` [console command](console.md) lists your application's routes:

```shell
cargo run -- route:list
```

Add `-v` to see each route's middleware, `--json` for machine-readable output, and `--path=admin` or `--handler=users` to filter the list.

<a name="checking-your-routes"></a>
Laravel Rust checks your routes when the application starts. If two routes share a method and URI, or a route is invalid, the application stops and lists every problem:

```text
the application's routes are invalid:
  - `GET /` is registered twice: by app::http::handlers::welcome::show and by app::http::handlers::home::index
```

Your tests create the application too, so a mistake in your routes fails your tests.

<a name="route-parameters"></a>
## Route parameters

To capture a segment of the URI, such as a user's ID, define a route parameter in braces:

```rust
route.get("/users/{user}", users::show);
route.get("/posts/{post}/comments/{comment}", comments::show);
```

Handlers receive parameters with the `Params` extractor, as whatever type you choose. Several parameters arrive as a tuple, in the order the URI names them:

```rust
use laravel::prelude::*;

pub async fn show(Params(id): Params<u64>) -> String {
    format!("User {id}")
}

pub async fn show_comment(Params((post, comment)): Params<(u64, u64)>) -> String {
    format!("Comment {comment} on post {post}")
}
```

If a parameter doesn't parse into its type, such as `/users/taylor` for a `u64`, the request is a `404` and your handler never runs.

> [!NOTE]
> Use `Params`, not Axum's `Path`. `Path` doesn't understand optional parameters, and rejects invalid values with a plain-text `400` instead of a `404`.

Text may come before a parameter, as in `/users/user-{id}`, but a parameter ends its segment. A route such as `/posts/{post}.html` fails at startup, so capture `/posts/{post}` and strip `.html` in your handler.

A wildcard parameter, written `{*path}`, captures the rest of the URI, including its slashes:

```rust
route.get("/files/{*path}", files::show);
```

When several routes match a URI, the most specific one wins, whatever order you register them in. So `/users/create` reaches a `/users/create` route even if you registered `/users/{user}` first.

<a name="optional-parameters"></a>
### Optional parameters

Add `?` to a parameter's name to make its segment optional. Optional parameters must come at the end of the URI:

```rust
route.get("/archive/{year?}/{month?}", archive::show);
```

This route matches `/archive`, `/archive/2026`, and `/archive/2026/10`. Receive optional parameters in a struct with `Option` fields, and choose defaults in your handler:

```rust
use laravel::prelude::*;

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

Tuples work too, with an `Option` for each optional parameter, so `Params<(u16, Option<u8>)>` fits `/archive/{year}/{month?}`.

<a name="records-in-route-parameters"></a>
### Records in route parameters

When a parameter holds a record's key, such as the post's ID in `/posts/{post}`, you may have Laravel Rust find the record before your handler runs. Implement `RouteModel` for the record's type, then take `Bound<Post>` as a handler argument:

```rust
use laravel::db;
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

`PARAMETER` names the route parameter, and `Key` is its type. A key that doesn't parse, or that `find` returns `None` for, is a `404`, and your handler doesn't run.

If you use [models](models.md#route-model-binding), you don't need any of this. A model implements `RouteModel` for you, and a handler takes it as an argument without `Bound`: `pub async fn show(post: Post)`.

To find a record outside a handler's arguments, such as in middleware, call `request.model` with the parameter's name:

```rust
let post: Post = request.model("post").await?;
```

<a name="routes-are-identified-by-their-handlers"></a>
## Routes are identified by their handlers

Routes don't have names. Instead, you link to a route by its handler:

```rust
use laravel::url;

let url = url::route(users::show, 1)?; // http://localhost/users/1

let redirect = Redirect::route(users::show, 1);
```

When a route's URI changes, every link follows. When you rename or remove its handler, every link to it fails to compile. Templates name the handler's path as `route:list` prints it, such as `{{ route("users::show", user) }}`. See [URL generation](urls.md).

<a name="route-groups"></a>
## Route groups

Route groups share attributes, such as a prefix or middleware, across many routes. Groups nest, and nested groups combine their attributes with their parents'.

<a name="prefixes"></a>
### Prefixes

`prefix` adds a URI prefix to each route in the group:

```rust
route.prefix("/admin").group(|route| {
    route.get("/users", admin::users::index); // Matches "/admin/users"...
});
```

<a name="middleware"></a>
### Middleware

To assign [middleware](middleware.md) to every route in a group, call `middleware` before `group`. You may combine it with other attributes:

```rust
use laravel::auth::Authenticate;

route.prefix("/admin").middleware(Authenticate).group(|route| {
    route.get("/", admin::dashboard);
    route.get("/reports", admin::reports);
});
```

You may assign middleware to a single route, too:

```rust
route.get("/profile", profile::show).middleware(Authenticate);
```

To keep a middleware from running on a group's routes, even one from the `web` or `api` group, call `without_middleware` before `group`, as [Excluding middleware](middleware.md#excluding-middleware) describes.

<a name="domain-routing"></a>
### Domain routing

Use `domain` to restrict a group to a host. A domain may capture a part of the host as a parameter, such as each customer's account in a multi-tenant application:

```rust
route.domain("admin.example.com").group(|route| {
    route.get("/dashboard", admin::dashboard);
});

route.domain("{account}.example.com").group(|route| {
    route.get("/users/{user}", users::show);
});
```

The second group matches `acme.example.com/users/42`. Domain parameters come before path parameters, so the handler takes `Params<(String, u64)>`, or a struct with fields `account: String` and `user: u64`.

Routes with a domain take precedence over routes without one. Among routes with a domain, the first one registered wins, so register specific hosts before patterns such as `{account}.example.com`.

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

<a name="resource-routes"></a>
## Resource routes

Most resources, such as photos, need routes to list, create, show, update, and delete them. Write a module of [handlers](handlers.md) named after those actions, and register the module with `resource!`:

```rust
use laravel::routing::resource;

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

A module without `create` or `edit`, such as an API module, gets only the other routes. `resource!` ignores the module's other functions, so register one such as `publish` yourself with `route.post(..)`. The routes are ordinary routes: handlers take `Params<u64>` for the photo, and `url::route(photos::show, photo.id)` links to them.

`resource!` registers the routes on the variable named `route`, the name that route files and group closures use.

The resource's name comes from the module's name, with underscores written as dashes, so `blog_posts` routes `/blog-posts/{blog_post}`. The parameter is the singular of the name, so `photos` has `{photo}` and `categories` has `{category}`. To choose another parameter, call `parameters`:

```rust
resource!(users).parameters([("users", "admin_user")]); // /users/{admin_user}
```

<a name="partial-resources"></a>
### Register only some actions

To register some of a module's actions, list them like a `use` declaration. To leave a few out, call `except`:

```rust
use laravel::routing::{Action, resource};

resource!(invoices::{index, show});
resource!(photos).except([Action::Create, Action::Edit]);
```

<a name="nested-resources"></a>
### Nest a resource in its parent's module

A resource that belongs to another one, such as a photo's comments, lives in its parent's module, in `src/http/handlers/photos/comments.rs`. Its URIs start with the parent's URI:

```rust
resource!(photos::comments);
// GET /photos/{photo}/comments, GET /photos/{photo}/comments/{comment}, ...
```

Handlers receive both parameters, as `Params<(u64, u64)>`. If a comment's ID is enough to find the comment, call `shallow`. The routes for one comment then leave out the photo, while listing, creating, and storing keep it:

```rust
resource!(photos::comments).shallow();
// GET /photos/{photo}/comments, POST /photos/{photo}/comments,
// GET /comments/{comment}, DELETE /comments/{comment}
```

Each module after `handlers` adds a level of nesting, so `resource!(admin::users)` routes `/admin/{admin}/users`. If a folder such as `admin` only groups handlers, import the module inside it, and add the prefix with a group:

```rust
use crate::http::handlers::admin::users;

route.prefix("/admin").group(|route| {
    resource!(users); // /admin/users, /admin/users/{user}, ...
});
```

<a name="single-resources"></a>
### Mark a resource as single

Some resources exist only once, such as the logged-in user's profile, so their URIs don't name one. Call `single` on them. A single resource takes every action except `index`:

```rust
resource!(profile).single();
// GET /profile, GET /profile/edit, PUT and PATCH /profile
```

<a name="resource-middleware"></a>
### Add middleware to some actions

`resource!` returns the resource's routes. Add [middleware](middleware.md) to all of them with `middleware`, or to some actions with `middleware_for`. To opt some actions out of a group's middleware, call `without_middleware_for`:

```rust
use laravel::auth::{Authenticate, EnsureEmailIsVerified};
use laravel::routing::{Action, resource};

route.middleware(Authenticate).group(|route| {
    resource!(photos)
        .middleware_for([Action::Store, Action::Update, Action::Destroy], EnsureEmailIsVerified)
        .without_middleware_for::<Authenticate>([Action::Index, Action::Show]);
});
```

<a name="fallback-routes"></a>
## Fallback routes

`fallback` defines a route that runs when no other route matches. Without one, unmatched requests get a `404` page:

```rust
route.fallback(pages::not_found);
```

The application skeleton's fallback, `async || laravel::abort(404)`, renders unknown pages with its Inertia [error page](errors.md#error-pages). A fallback in your web route file runs the `web` middleware group, like the file's other routes. A fallback handles only URIs under its group's prefix, so your API's fallback handles `/api/..` and your web fallback handles everything else.

<a name="static-files"></a>
Before a request reaches your fallback, Laravel Rust serves a matching file from your `public` directory, if there is one.

<a name="form-method-spoofing"></a>
## Form method spoofing

HTML forms can only send `GET` and `POST` requests. To call a `PUT`, `PATCH`, or `DELETE` route from a form, add a hidden `_method` field. Laravel Rust uses its value as the request method:

```html
<form action="/posts/1" method="POST">
    <input type="hidden" name="_method" value="DELETE">
    <input type="hidden" name="_token" value="...">
</form>
```

In a form that uploads files, put `_method` before your file inputs. [Inertia](inertia.md) and other JavaScript clients send real `PUT`, `PATCH`, and `DELETE` requests, so they don't need `_method`.

<a name="accessing-the-current-route"></a>
## Accessing the current route

[Middleware](middleware.md) don't have extractors, so they read a domain or path parameter with `request.route("user")`. It returns `None` when the parameter is absent. To parse a parameter as `Params` does, use `request.route_as::<u64>("user")?`.

`current_route` returns the route that matched the request, and `route_is` tells you whether a handler handles it:

```rust
if let Some(route) = request.current_route() {
    route.uri();     // "/users/{user}"
    route.handler(); // "app::http::handlers::users::show"
}

if request.route_is(users::show) {
    // ...
}
```

Global middleware run before routing, so `current_route()` returns `None` there. Route middleware and handlers see the matched route.

<a name="cors"></a>
## CORS

When JavaScript on another domain calls your application, such as a single-page app calling your API, browsers first ask whether you allow it. Laravel Rust answers these cross-origin resource sharing (CORS) requests for you, using the `cors` section of your [configuration](configuration.md). By default, any origin may call routes under `api/*`, and no other routes.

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
| `origin_patterns` | Regular expressions for other origins: `OriginPattern::new(r"https://pr-\d+\.preview\.dev")` | none |
| `methods` | The methods they may use | any |
| `headers` | The request headers they may send | any |
| `exposed_headers` | The response headers their JavaScript may read | none |
| `max_age` | How long browsers may cache a preflight's answer | none |
| `credentials` | Whether requests may carry cookies | `false` |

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

It responds with a `200` once your application has booted, and a `503` if it couldn't, such as when a provider's `boot` failed. It runs before any middleware, so probes by IP address work.

The health route doesn't check your database. Services are built on first use, so a database that's down fails the requests that need it, not the health check. If your application shouldn't serve requests without its database, query it while booting. A failed query stops the application from starting:

```rust
use laravel::db;

Application::configure()
    .booted(async |_| {
        db::query!("SELECT 1").statement().await?;

        Ok(())
    })
```
