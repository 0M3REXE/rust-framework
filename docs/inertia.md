# Inertia

- [Introduction](#introduction)
- [The Inertia middleware](#the-inertia-middleware)
- [The root view](#the-root-view)
    - [Rendering the root view yourself](#rendering-the-root-view-yourself)
- [Rendering pages](#rendering-pages)
    - [Props](#props)
    - [Lazy, deferred, and other props](#lazy-deferred-and-other-props)
- [Shared data](#shared-data)
- [Forms](#forms)
    - [Validation errors](#validation-errors)
    - [Flash data](#flash-data)
    - [Redirects](#redirects)
- [Error pages](#error-pages)
    - [Rendering an error as a page](#rendering-an-error-as-a-page)
- [Live props](#live-props)
    - [Listen on one channel](#listen-on-one-channel)
    - [Throttle refreshes](#throttle-refreshes)
    - [Broadcast new values](#broadcast-new-values)
    - [Set up the client](#set-up-the-client)
- [Asset versioning](#asset-versioning)
- [Server-side rendering](#server-side-rendering)
- [Testing pages](#testing-pages)
    - [Scoping assertions](#scoping-assertions)
    - [Testing partial reloads](#testing-partial-reloads)

<a name="introduction"></a>
## Introduction

[Inertia](https://inertiajs.com) lets you build a single-page application with React, Vue, or Svelte while your Rust handlers keep the routing and data loading. There's no API to build: your handlers render page components and pass them props.

Inertia support is built into Laravel Rust and on by default. The [application skeleton](installation.md) comes set up with React, TypeScript, Tailwind, and Vite Plus, so you can start building pages right away.

<a name="the-inertia-middleware"></a>
## The Inertia middleware

Your application has a `HandleInertiaRequests` middleware in `src/http/middleware`. You customize Inertia by implementing methods of the `inertia::Middleware` trait. Each method has a default, so you implement only the ones you need:

```rust
use laravel::http::Request;
use laravel::inertia::{self, Props, props};

pub struct HandleInertiaRequests;

impl inertia::Middleware for HandleInertiaRequests {
    async fn share(&self, _request: &Request) -> laravel::Result<Props> {
        Ok(props! {
            name => laravel::config().app.name.clone(),
        })
    }

    fn error_page(&self) -> Option<&str> {
        Some("Error")
    }
}
```

Other methods change the [root view](#rendering-the-root-view-yourself), the [asset version](#asset-versioning), and anything else about how pages render, through `configure`.

The skeleton adds the middleware to the `web` [middleware group](middleware.md#middleware-groups) in `src/app.rs`:

```rust
.with_middleware(|middleware, _| {
    middleware.web(|web| {
        web.append(inertia::middleware(HandleInertiaRequests));
    });
})
```

Inertia works only on routes that run this middleware. On an `api` route, `inertia::render` returns a server error.

<a name="the-root-view"></a>
## The root view

The first visit to your application renders the root view: the HTML document your pages live in. By default, it's the `app` [view](views.md), in `resources/views/app.html`:

```html
<!DOCTYPE html>
<html lang="en">
    <head>
        <meta charset="utf-8">
        {{ vite_react_refresh() }}
        {{ vite("resources/js/app.tsx", "resources/js/pages/" ~ page.component ~ ".tsx") }}
        {{ inertia_head }}
    </head>
    <body>
        {{ inertia }}
    </body>
</html>
```

| In the root view | What it renders |
| --- | --- |
| `{{ inertia }}` | The page itself. |
| `{{ inertia_head }}` | The page's [head metadata](head.md#in-inertia-pages). |
| `{{ page }}` | The page object, with its `component`, `props`, `url`, and `version`. |
| `{{ vite(...) }}` | The asset tags for your Vite entry points. |
| `{{ vite_react_refresh() }}` | React Fast Refresh, while Vite's development server runs. |

The root view is a view like any other. It sees the data [shared with every view](views.md#sharing-data-with-all-views), and it may extend a layout. To pass it data for a single response, use `with_view_data`:

```rust
Ok(inertia::render("Dashboard", props! {})?.with_view_data("theme", "dark"))
```

Outside [debug mode](configuration.md#debug-mode), Laravel Rust reads the root view and Vite's manifest once. Restart your application after you rebuild your assets.

<a name="rendering-the-root-view-yourself"></a>
### Rendering the root view yourself

To use another view as the root view, override your middleware's `root_view` method and give the view's name to `page.view(..)`:

```rust
use laravel::inertia::{self, RootPage};
use laravel::view::Html;

impl inertia::Middleware for HandleInertiaRequests {
    fn root_view(&self, page: &RootPage<'_>) -> laravel::Result<Html> {
        page.view("layouts.inertia").render()
    }
}
```

<a name="rendering-pages"></a>
## Rendering pages

To render a page, call `inertia::render` in a handler with a page component's name and its props:

```rust
use laravel::inertia::{self, Response, props};
use laravel::prelude::*;

pub async fn show(users: Inject<Users>, Params(id): Params<u64>) -> laravel::Result<Response> {
    let user = users.find(id).await?.or_abort(404)?;

    inertia::render("Users/Show", props! { user })
}
```

Page components live in `resources/js/pages`, so `Users/Show` renders `resources/js/pages/Users/Show.tsx`.

A page with no props of its own, besides the [shared ones](#shared-data), doesn't need a handler. [`route.inertia("/about", "About")`](routing.md#view-and-inertia-routes) renders the `About` component. For Inertia's other options, such as `clear_history` and `encrypt_history`, take the request's `Inertia` as a handler argument.

<a name="props"></a>
### Props

Build props with the `props!` macro, which works like `data!` for views. It takes variables by name, and `name => value` pairs. Quote a key that isn't a Rust identifier, such as a dot-notation path for nested props:

```rust
inertia::render("Users/Show", props! { user, can_edit => true, "auth.permissions" => ["edit"] })
```

A key is the name as you write it, so `can_edit` stays `can_edit`. When a page expects camelCase, write `canEdit => can_edit`. A variable named on its own is borrowed, so you may keep using it afterward. A `name => value` pair takes the value, so pass `&value` to keep it.

An `if` block adds its props only when its condition holds. `else if`, `else`, and `if let` work as they do in Rust:

```rust
inertia::render("Users/Show", props! {
    user,
    if user.is_admin {
        can_edit => true,
    }
    if let Some(team) = &user.team {
        team,
    }
})
```

A prop in a block whose condition doesn't hold isn't sent at all, unlike an `Option` prop, which is sent as `null`. You may also pass any `Serialize` struct instead of `props!`:

```rust
#[derive(Serialize)]
struct ShowProps {
    user: User,
    can_edit: bool,
}

inertia::render("Users/Show", ShowProps { user, can_edit: true })
```

<a name="lazy-deferred-and-other-props"></a>
### Lazy, deferred, and other props

Some props are slow to load, or only some visits need them. Inertia's prop types control when a prop's data loads and how the client combines it. This page loads the user's posts right after the first render, so the slow query doesn't hold up the page:

```rust
use laravel::inertia::{self, Response, props};
use laravel::prelude::*;

pub async fn show(users: Inject<Users>, posts: Inject<Posts>, Params(id): Params<u64>) -> laravel::Result<Response> {
    let user = users.find(id).await?.or_abort(404)?;

    let user_id = user.id;

    inertia::render("Users/Show", props! {
        user,
        posts => inertia::defer(async move || posts.for_user(user_id).await),
    })
}
```

A callback runs after your handler returns, so it can't borrow the handler's variables. Move what it needs into it with `async move`, and copy or clone a value the handler still uses, as with `user_id` above.

| Prop | Behavior |
| --- | --- |
| `inertia::lazy(async \|\| { .. })` | Computed only when the prop is part of the response. |
| `inertia::optional(..)` | Sent only when a partial reload asks for it. |
| `inertia::defer(..)` | Left out of the first render. The page fetches it right after. |
| `inertia::always(value)` | Sent with every response, even partial reloads that didn't ask for it. |
| `inertia::merge(value)` | Appended to its existing value on the page, as in "load more" lists. |
| `inertia::once(..)` | Resolved once and remembered by the page. `.until(7.days())` makes the page forget it after that time. |
| `inertia::scroll_with(async \|\| { .. })` | A [paginator](pagination.md#infinite-scroll) for Inertia's `<InfiniteScroll>`. `inertia::scroll(paginator)` takes one you already fetched. |

A callback may return a `laravel::Result` and use `?`. Its error is handled like one your handler returns, so `or_abort` works inside it too. To keep a failing prop from failing the whole page, mark it `.rescue()`. The page then receives the other props, and Inertia's client learns that this one failed:

```rust
posts => inertia::defer(async move || posts.for_user(user_id).await).rescue(),
```

<a name="shared-data"></a>
## Shared data

Every page receives the props that your middleware's `share` method returns. Put data your layouts need there, such as the application's name or the logged-in user. `share` is async and returns a `laravel::Result`, so it may load data and use `?`.

To share the logged-in user, call [`request.user()`](authentication.md#retrieving-the-logged-in-user). Pages receive `null` for a guest:

```rust
use laravel::http::Request;
use laravel::inertia::{self, Props, props};
use serde_json::json;

impl inertia::Middleware for HandleInertiaRequests {
    async fn share(&self, request: &Request) -> laravel::Result<Props> {
        let user: Option<User> = request.user().await?;

        Ok(props! {
            auth => json!({ "user": user }),
        })
    }
}
```

Your user type must implement `Serialize`. Mark its password and remember token `#[serde(skip_serializing)]`, so pages never receive them.

`share` runs on every request, before your handler. A value your handler changes, such as the session's cart, or one that's expensive to compute, belongs in a [lazy](#lazy-deferred-and-other-props) prop, which Inertia computes when the page renders. A clone of the session shares its data, so a lazy prop may keep one:

```rust
async fn share(&self, request: &Request) -> laravel::Result<Props> {
    let session = request.session()?.clone();

    Ok(props! {
        cartCount => inertia::lazy(async move || {
            session.get::<Vec<String>>("cart").unwrap_or_default().len()
        }),
    })
}
```

Because `share` reads the user before your handler runs, redirect after a login or logout, so the next page shares the new user.

<a name="forms"></a>
## Forms

<a name="validation-errors"></a>
### Validation errors

Validate a form with [typed validation](validation.md), using `Valid<T>` or `request.validate::<T>().await?`. When validation fails, Laravel Rust redirects the user back, and the errors arrive in the page's `errors` prop, where Inertia's form helpers read them.

For an error you find in the handler itself, such as a name that's already taken, return it with `invalid!`. It redirects back the same way:

```rust
use laravel::validation::invalid;

invalid!(name => "This name is already in use.");
```

> [!NOTE]
> The Inertia crate's own `back_with_errors` and `ValidationErrors` are for plain Axum applications. In Laravel Rust, use `invalid!` or `Redirect::back().with_errors(..)`.

<a name="flash-data"></a>
### Flash data

Flash data reaches the next page in its `flash` field instead of its props, so the browser's history doesn't keep it. Use it for notifications, such as a toast after a form saves:

```rust
use laravel::inertia;
use laravel::prelude::*;

pub async fn store() -> laravel::Result<Redirect> {
    // Create the user...

    inertia::flash("toast", "User created!")?;

    Ok(Redirect::back())
}
```

The value may be anything that serializes to JSON. To flash data to the page you're rendering, chain `flash` onto `render`:

```rust
Ok(inertia::render("Users/Index", props! { users })?.flash("toast", "Welcome back!"))
```

To flash and redirect in one chain, take the request's `Inertia` as a handler argument: `inertia.flash("toast", "User updated!").back()`.

<a name="redirects"></a>
### Redirects

Redirect with [`Redirect`](responses.md#redirects), as you would anywhere else. After a `PUT`, `PATCH`, or `DELETE` request, Laravel Rust turns a `302` into the `303` that Inertia needs.

To send the user to an external URL, or to force a full page load, use `location`:

```rust
inertia::location("https://billing.stripe.com/...")
```

<a name="error-pages"></a>
## Error pages

Your application's errors may render as an Inertia page, so they share your layout. Return the page component's name from your middleware's `error_page` method, as the skeleton does:

```rust
use laravel::inertia;

impl inertia::Middleware for HandleInertiaRequests {
    fn error_page(&self) -> Option<&str> {
        Some("Error")
    }
}
```

The `Error` component receives `status` and `message` props, along with your shared props. Read shared props as optional there, because a shared prop that fails is left out of the error page. Requests that expect JSON still get JSON, and failures in [debug mode](errors.md#debug-mode) still show the debug page.

On routes that run the middleware, the error page replaces your [error views](errors.md#error-pages). To render "not found" pages with it too, add a fallback route to your web routes: `route.fallback(async || laravel::abort(404))`.

<a name="rendering-an-error-as-a-page"></a>
### Rendering an error as a page

To give one type of error a page of its own, such as a declined card with a link to update it, register a [renderer](errors.md#rendering-errors) in `src/app.rs` that renders the page with the request's Inertia:

```rust
use laravel::inertia::props;
use laravel::prelude::*;
use serde_json::json;

#[derive(Debug, thiserror::Error)]
#[error("Your card was declined.")]
pub struct CardDeclined {
    pub code: String,
}

Application::configure()
    .with_exceptions(|exceptions, _| {
        exceptions.status::<CardDeclined>(402).render(|error: &CardDeclined, request, status| {
            if request.expects_json() {
                return Some((status, Json(json!({ "message": error.to_string(), "code": error.code }))).into_response());
            }

            let page = request.inertia()?.render("Billing/CardDeclined", props! { code => &error.code });

            Some((status, page).into_response())
        });
    })
```

`request.inertia()` is `None` on routes without Inertia's middleware, so `?` leaves those errors to the default rendering.

<a name="live-props"></a>
## Live props

A live prop refreshes when the page receives one of its [broadcast events](broadcasting.md). Use it for values that change while the page is open, such as an order's status or an unread count. The client refreshes the prop with a partial reload, so it gets whatever your handler returns at that moment.

To make a prop live, pass `inertia::on(&event)` to its `live` method. The prop listens for the event on each channel the event broadcasts on:

```rust
use laravel::event::Event;
use laravel::inertia::{self, Response, props};
use laravel::prelude::*;

#[derive(Event)]
#[event(broadcast(private = "orders.{order_id}"))]
pub struct OrderUpdated {
    pub order_id: u64,
}

pub async fn show(orders: Inject<Orders>, Params(order_id): Params<u64>) -> laravel::Result<Response> {
    inertia::render("Orders/Show", props! {
        order => inertia::lazy(async move || orders.find(order_id).await)
            .live(inertia::on(&OrderUpdated { order_id })?),
    })
}
```

`on` only builds the listeners. It doesn't dispatch the event. To refresh a prop from several events, call `live` once for each event. A live prop may also be deferred, optional, once, or always, but a `merge` prop can't be live.

<a name="listen-on-one-channel"></a>
### Listen on one channel

A prop listens on every channel its event broadcasts on. If `OrderUpdated` broadcasts on `orders.42` and `orders`, the prop refreshes when any order changes. To listen on one channel, or to listen without an event value, name the channel with `inertia::on_channel`:

```rust
use laravel::broadcast::Channel;

recent => inertia::defer(async move || orders.recent().await)
    .live(inertia::on_channel::<OrderUpdated>(Channel::private("orders")?)),
```

`on_channel` uses the event's name from its derive. If the event implements `broadcast_as` itself, use `on` with an event value instead.

<a name="throttle-refreshes"></a>
### Throttle refreshes

By default, the client refreshes each live prop at most once per second. To change the interval for one prop, pass a length of time to `throttle`. The client collects the events it receives during the interval into one refresh:

```rust
recent => inertia::defer(async move || orders.recent().await)
    .live(inertia::on_channel::<OrderUpdated>(Channel::private("orders")?))
    .throttle(5.seconds()),
```

<a name="broadcast-new-values"></a>
### Broadcast new values

By default, every page that listens for an event requests the new value, so a dashboard open in a thousand tabs turns one event into a thousand requests. To avoid them, send the new values with the event. In a [custom `Broadcast` implementation](broadcasting.md#custom-broadcasts), return them from `broadcast_props`, keyed by prop name:

```rust
use laravel::broadcast::{Broadcast, Channel};
use laravel::event::Event;
use serde_json::{Value, json};

#[derive(Event)]
#[event(broadcast)]
pub struct OrderUpdated {
    pub order_id: u64,
    pub status: String,
}

impl Broadcast for OrderUpdated {
    fn broadcast_on(&self) -> laravel::Result<Vec<Channel>> {
        Ok(vec![Channel::private(format!("orders.{}", self.order_id))?])
    }

    fn broadcast_props(&self) -> laravel::Result<Value> {
        Ok(json!({ "order": { "id": self.order_id, "status": self.status } }))
    }
}
```

The client writes these values into the page without a request.

> [!WARNING]
> Every subscriber to a channel receives the same values. Broadcast only values that every subscriber may see, and leave values that depend on the user to a reload.

Inertia's client sends the page's socket ID with each request. So when your handler dispatches the event with `broadcast::event(event).to_others()`, the page that made the change doesn't refresh. See [Dispatch options](broadcasting.md#dispatch-options).

<a name="set-up-the-client"></a>
### Set up the client

Live props need Inertia's client 3.11 or later. Pass a transport to the `live` option of `createInertiaApp`. For Reverb with React, configure Echo and pass the `echo()` transport in `resources/js/app.tsx`:

```js
import { createInertiaApp } from '@inertiajs/react';
import { echo } from '@inertiajs/react/echo';
import { configureEcho } from '@laravel/echo-react';

configureEcho({ broadcaster: 'reverb' });

createInertiaApp({
    live: echo(),
    // ...
});
```

The client subscribes and unsubscribes as the user navigates. Private and presence channels need authorization. See [Authorizing subscriptions](broadcasting.md#authorizing-subscriptions).

<a name="asset-versioning"></a>
## Asset versioning

When you deploy new assets, Inertia reloads the page on the next visit, so users pick them up. By default, the asset version is a hash of your Vite manifest, so each build gets a new version. To use a version of your own, return it from your middleware's `version` method.

<a name="server-side-rendering"></a>
## Server-side rendering

Server-side rendering pre-renders your pages on the server, so the first visit arrives as complete HTML. SSR is off by default. Turn it on with `INERTIA_SSR=true`.

In development, Vite renders your pages. In production, build the SSR bundle with `npm run build:ssr`, and run it alongside your application with `node bootstrap/ssr/app.js`. Build it before you start your application, because outside debug mode Laravel Rust checks for the bundle only once.

If the SSR server is down, or a page fails to render, the page renders in the browser instead.

<a name="testing-pages"></a>
## Testing pages

In your [HTTP tests](testing.md), use `assert_inertia` to assert on the page that a response rendered:

```rust
use laravel::testing::prelude::*;

#[laravel::test]
async fn the_user_page_shows_the_user(app: Application) {
    app.get("/users/1")
        .await
        .assert_inertia()
        .component("Users/Show")
        .has("user")
        .equals("user.name", "Taylor")
        .missing("user.password");
}
```

Prop paths use "dot" notation, such as `user.name` or `users.0.name`. `component` also asserts that the component has a page file in `resources/js/pages`, so a misspelled component name fails the test.

| Assertion | Asserts |
| --- | --- |
| `component(name)`, `url(url)`, `version(version)` | The page's component, URL, or asset version. |
| `has(path)`, `missing(path)` | That a prop exists, or doesn't. |
| `has_any(&[..])` | That at least one of the props exists. |
| `equals(path, value)` | A prop's value. Objects match in any key order. |
| `satisfies(path, \|value: T\| ..)` | That a prop reads as a `T` and passes the check, as in `\|views: u64\| views > 10`. |
| `contains(path, item)` | That a list or object prop has an item equal to the given one. |
| `has_count(path, count)`, `has_count_in(path, 1..=3)` | How many items a list or object prop has. |
| `deferred(group, &[..])` | The props deferred in a group. |
| `flash(path, value)`, `has_flash(path)`, `missing_flash(path)` | The page's flash data. |
| `scope(path, ..)`, `first(path, ..)`, `each(path, ..)` | The props of a nested object or list item. See [Scoping assertions](#scoping-assertions). |

<a name="scoping-assertions"></a>
### Scoping assertions

To assert on a nested object, scope into it with `scope`. Paths inside the closure start at the scoped prop. `first` scopes into the first item of a list, and `each` scopes into every item:

```rust
app.get("/posts")
    .await
    .assert_inertia()
    .has_count("posts", 2)
    .first("posts", |post| {
        post.equals("title", "Hello")
            .satisfies("views", |views: u64| views > 10)
            .scope("author", |author| author.equals("name", "Taylor").etc())
    })
    .each("posts", |post| post.has("id").missing("author.email").etc());
```

A scope fails if its closure doesn't assert on every prop in the scoped value, so a test fails when the page gains a prop it doesn't expect. To allow the props you don't assert on, call `etc()`.

<a name="testing-partial-reloads"></a>
### Testing partial reloads

To test the props a partial reload gets, reload the page you asserted on. `reload_only` asks for only the given props, as `router.reload({ only: [..] })` does in the browser. `reload_except` asks for every prop except the given ones, and `reload` reloads the whole page. The reload sends the original request's headers, cookies, and user, and awaiting it returns the reloaded page:

```rust
let page = app.get("/posts/1").await.assert_inertia();

page.missing("reviews");

page.reload_only(&["reviews"]).await.has_count("reviews", 3);

page.reload_except(&["reviews"]).await.has("post").missing("reviews");
```

To load a page's [deferred props](#lazy-deferred-and-other-props) as the browser does after the first render, use `load_deferred_props`. To load the props of only some groups, use `load_deferred_groups`:

```rust
let page = app.get("/dashboard").await.assert_inertia();

page.missing("stats").deferred("default", &["stats"]);

page.load_deferred_props().await.has("stats.visits");

page.load_deferred_groups(&["sidebar"]).await.has("teams");
```
