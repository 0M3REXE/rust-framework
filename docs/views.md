# Views

- [Introduction](#introduction)
- [Creating and rendering views](#creating-and-rendering-views)
    - [Nested view directories](#nested-view-directories)
    - [Rendering a view to a string](#rendering-a-view-to-a-string)
- [Passing data to views](#passing-data-to-views)
    - [Sharing data with all views](#sharing-data-with-all-views)
    - [Passing markup](#passing-markup)
- [Rendering fragments](#rendering-fragments)
- [Reloading views](#reloading-views)
- [Views from packages](#views-from-packages)
- [Other template engines](#other-template-engines)
- [Testing views](#testing-views)

<a name="introduction"></a>
## Introduction

Returning a whole HTML document from a handler as a string isn't practical. Views put your HTML in its own files, under `resources/views`, so your handlers only gather the data a page needs. Views are [templates](templates.md) written in [Jinja](https://jinja.palletsprojects.com)'s syntax, and every value they display is escaped for HTML. A simple view might look like this:

```html
<!-- resources/views/greeting.html -->

<html>
    <body>
        <h1>Hello, {{ name }}</h1>
    </body>
</html>
```

To learn how to write templates, see [Templates](templates.md).

> [!NOTE]
> New Laravel Rust applications render their pages with [Inertia](inertia.md) and React. Views are for applications that send HTML from the server, and for the HTML parts of any application, such as Inertia's [root view](inertia.md#the-root-view) and your emails.

<a name="creating-and-rendering-views"></a>
## Creating and rendering views

To create a view, place a file with the `.html` extension in `resources/views`. Then return it from a handler with the `view` function:

```rust
use laravel::prelude::*;
use laravel::view::View;

pub async fn show() -> View {
    view("greeting", data! { name => "James" })
}
```

The first argument is the view's name, without its extension. The second is the data the view displays. For a view that needs no data, pass `()`, as in `view("about", ())`.

Laravel Rust sends the view with a `text/html` content type. If the view doesn't exist, or displays data it wasn't given, the response is a `500`, and in [debug mode](errors.md#debug-mode) the error page shows the template's file and line.

For a page with no data of its own, you don't need a handler at all. [`route.view("/about", "about")`](routing.md#view-and-inertia-routes) renders the `about` view.

<a name="nested-view-directories"></a>
### Nested view directories

Views may live in subdirectories of `resources/views`. Use "dot" notation to name them, so `resources/views/admin/profile.html` is `admin.profile`:

```rust
view("admin.profile", data! { name => "Taylor" })
```

Templates refer to each other by the same names, as in `{% extends "layouts.app" %}`.

<a name="rendering-a-view-to-a-string"></a>
### Rendering a view to a string

To render a view yourself, call `render`. It returns `Html`, which you may turn into a `String`:

```rust
let html = view("reports.summary", data! { month => "October", orders => 42 }).render()?;

let html: String = html.into_string();
```

To check whether a view exists, call `laravel::view::exists`:

```rust
if laravel::view::exists("admin.profile") {
    // ...
}
```

<a name="passing-data-to-views"></a>
## Passing data to views

The `data!` macro builds a view's data. It takes variables by name, and `name => value` pairs. Quote a name that isn't a Rust identifier:

```rust
use laravel::prelude::*;
use laravel::view::View;

use crate::models::User;

pub async fn index() -> laravel::Result<View> {
    let users = User::all().await?;

    Ok(view("users.index", data! { users, title => "Users", "page-class" => "wide" }))
}
```

The data may also be any struct that derives `Serialize`. Each field becomes a variable in the view:

```rust
#[derive(Serialize)]
struct Dashboard {
    user: User,
    orders: Vec<Order>,
}

view("dashboard", Dashboard { user, orders })
```

<a name="sharing-data-with-all-views"></a>
### Sharing data with all views

Sometimes every view needs the same data, such as your support email address. Share it in `with_views` in `src/app.rs`:

```rust
use laravel::prelude::*;

Application::configure()
    .with_views(|views, config| {
        views.share("support_email", config.mail.from.email());
    })
```

A package shares data the same way, through `app.views()` in its service provider's `register` method.

For data that depends on the request, such as the logged-in user, call `laravel::view::share` from a [middleware](middleware.md). Only that request's views receive it:

```rust
use laravel::http::{Next, Request, Response, middleware};

#[middleware]
pub async fn share_user(request: Request, next: Next) -> laravel::Result<Response> {
    let user: Option<User> = request.user().await?;

    laravel::view::share("user", user);

    Ok(next.run(request).await)
}
```

When names collide, a view's own data wins over data shared for the request, which wins over data shared with every view.

<a name="passing-markup"></a>
### Passing markup

Templates escape everything they display. To pass markup that your handler built, such as HTML rendered from trusted Markdown with the [`markdown`](https://docs.rs/markdown) crate, use `with_html`. The view displays that markup as it is:

```rust
use laravel::prelude::*;
use laravel::view::{Html, View};

use crate::models::Post;

pub async fn show(post: Post) -> laravel::Result<View> {
    let body = Html::raw(markdown::to_html(post.body.as_deref().unwrap_or_default()));

    Ok(view("posts.show", data! { post }).with_html("body", body))
}
```

> [!WARNING]
> Pass only markup you trust this way. Anything a user typed could inject scripts into your page.

<a name="rendering-fragments"></a>
## Rendering fragments

Sometimes a client needs only one part of a page, such as the results of a search that updates as the user types. Instead of a second view, render one of the page's blocks. Here, the `results` block holds the list:

```html
<!-- resources/views/users/index.html -->

{% extends "layouts.app" %}

{% block content %}
    <form method="GET" action="/users">
        <input type="search" name="q">
        <button type="submit">Search</button>
    </form>

    <ul id="results">
        {% block results %}
            {% for user in users %}
                <li>{{ user.name }}</li>
            {% endfor %}
        {% endblock %}
    </ul>
{% endblock %}
```

`fragment_if` renders only the block when its condition holds:

```rust
use laravel::prelude::*;
use laravel::view::View;

use crate::models::User;

pub async fn index(request: Request) -> laravel::Result<View> {
    let search = request.query("q").unwrap_or_default();
    let users = User::query().filter(User::name.contains(&search)).get().await?;

    let partial = request.query("fragment").as_deref() == Some("results");

    Ok(view("users.index", data! { users }).fragment_if(partial, "results"))
}
```

Now `/users?q=Alice` returns the whole page, and `/users?q=Alice&fragment=results` returns only the list. When a handler always returns the block, use `.fragment("results")`.

<a name="reloading-views"></a>
## Reloading views

In [debug mode](configuration.md#debug-mode), Laravel Rust reads each view every time it renders, so your edits show up when you refresh the page. Otherwise, it compiles each view the first time it renders, and keeps it until the application restarts.

<a name="views-from-packages"></a>
## Views from packages

A [package](packages.md) embeds its views in the binary with `laravel::embed!`, so a deployed application has them. Register them under a namespace through `app.views()` in the package's service provider:

```rust
use laravel::container::Registrar;
use laravel::foundation::ServiceProvider;

pub struct BillingServiceProvider;

impl ServiceProvider for BillingServiceProvider {
    fn register(&self, app: &mut Registrar) {
        app.views().namespace("billing", laravel::embed!("resources/views"));
    }
}
```

A package's view names start with its namespace, so `billing::invoice` is the package's `resources/views/invoice.html`. To customize one, put your own version in `resources/views/vendor/billing/invoice.html`, which Laravel Rust checks first.

`namespace` also takes a directory, for your own views that live outside `resources/views`, such as `views.namespace("mail", "resources/mail")` in `with_views`.

<a name="other-template-engines"></a>
## Other template engines

Laravel Rust renders `.html` views with [MiniJinja](https://docs.rs/minijinja). A package may add an engine for another extension, such as `.md`, by implementing `laravel::view::Engine`, and register it in its service provider's `register` method:

```rust
use laravel::view::{Engine, Html, Template};

pub struct Markdown;

impl Engine for Markdown {
    fn render(&self, template: &Template<'_>) -> laravel::Result<Html> {
        Ok(Html::raw(markdown::to_html(&template.source()?)))
    }
}

app.views().engine("md", Markdown);
```

Views with that extension then render through the engine. See the `Engine` Rustdoc for what an engine receives and the helpers it should offer.

<a name="testing-views"></a>
## Testing views

In your [HTTP tests](testing.md), you may assert which view a response rendered, and with what data:

```rust
use laravel::testing::prelude::*;

#[laravel::test]
async fn the_users_page_lists_users(app: Application) {
    app.get("/users")
        .await
        .assert_view_is("users.index")
        .assert_view_has("users.0.name", "Taylor")
        .assert_view_missing("errors");
}
```

`assert_view_has` takes a dot-notation key, such as `users.0.name`, and checks the view's own data, not data [shared](#sharing-data-with-all-views) with every view.
