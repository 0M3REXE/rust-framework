# Views

- [Introduction](#introduction)
- [Creating and rendering views](#creating-and-rendering-views)
    - [Nested view directories](#nested-view-directories)
    - [Returning views from handlers](#returning-views-from-handlers)
- [Passing data to views](#passing-data-to-views)
    - [Sharing data with all views](#sharing-data-with-all-views)
    - [Passing markup](#passing-markup)
- [Rendering fragments](#rendering-fragments)
- [Reloading views](#reloading-views)
- [Views from packages](#views-from-packages)
- [Testing views](#testing-views)
- [Other template engines](#other-template-engines)

<a name="introduction"></a>
## Introduction

Views keep your HTML out of your handlers, in files under `resources/views`, so your Rust code can focus on the data a page needs. By default, they're [templates](templates.md) written in [Jinja](https://jinja.palletsprojects.com)'s syntax and rendered by [MiniJinja](https://docs.rs/minijinja). `{{ }}` displays data, a template extends a layout and fills its blocks, and every value is escaped.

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
> New Laravel Omega applications render their pages with [Inertia](inertia.md) and React. Views are for applications that send HTML from the server, and for the HTML parts of any application, such as Inertia's [root view](inertia.md#the-root-view).

<a name="creating-and-rendering-views"></a>
## Creating and rendering views

To create a view, place a file with the `.html` extension in `resources/views`. Then render it with the `view` function:

```rust
use laravel::view::{View, data, view};

route.get("/", async || {
    view("greeting", data! { name => "James" })
});
```

The first argument is the view's name, without its extension, and the second is the data it displays. For a view that needs no data, pass `()`, as in `view("about", ())`.

<a name="nested-view-directories"></a>
### Nested view directories

Views may live in subdirectories of `resources/views`. Use "dot" notation to name them, so `resources/views/admin/profile.html` is `admin.profile`, as in `view("admin.profile", data! { user })`. Templates refer to each other by the same names, as in `{% extends "layouts.app" %}`.

<a name="returning-views-from-handlers"></a>
### Returning views from handlers

A `View` is a response, so you may return it from a handler, and Laravel Omega sends it with a `text/html` content type. A view fails to render if it doesn't exist, has a syntax error, or displays data it wasn't given. In that case the response is a `500`, and the [debug page](errors.md#debug-mode) shows the template's file and line.

For a page with no data of its own, [`route.view("/about", "about")`](routing.md#view-and-inertia-routes) renders the `about` view.

To render a view to a string yourself, call `render`:

```rust
let html = view("emails.welcome", data! { user }).render()?;
let text: String = html.into_string();
```

To check whether a view exists, use `laravel::view::exists("emails.welcome")`.

<a name="passing-data-to-views"></a>
## Passing data to views

The `data!` macro builds a view's data. It takes variables by name, `name => value` pairs, and `"name" => value` pairs for names that aren't Rust identifiers:

```rust
let users = users.all().await;

view("users.index", data! { users, title => "Users", "page-class" => "wide" })
```

The data may also be any type that derives `Serialize`:

```rust
#[derive(Serialize)]
struct Dashboard {
    user: User,
    orders: Vec<Order>,
}

view("dashboard", Dashboard { user, orders })
```

Each field becomes a variable, so the data must serialize to a map, as structs and `data!` do. A value that can't be serialized, such as a map with compound keys, fails the render with an error naming it.

<a name="sharing-data-with-all-views"></a>
### Sharing data with all views

To give every view the same data, share it in `with_views` in `src/app.rs`, or through `app.views()` in a service provider's `register` method:

```rust
Application::configure()
    .with_views(|views, config| {
        views.share("support_email", config.mail.from.email());
    })
```

For data that depends on the request, such as the signed-in user, call `laravel::view::share` from a [middleware](middleware.md). Only that request's views receive it:

```rust
#[middleware]
pub async fn share_user(request: Request, next: Next) -> laravel::Result<Response> {
    laravel::view::share("user", current_user(&request).await?);

    Ok(next.run(request).await)
}
```

When names collide, a view's own data wins over data shared for the request, which wins over data shared by the application.

<a name="passing-markup"></a>
### Passing markup

Templates escape everything they display. To pass markup your handler built, such as HTML rendered from trusted Markdown, use `with_html`. Templates display that markup as is, and it replaces any data with the same name:

```rust
view("posts.show", data! { post }).with_html("body", markdown_to_html(&post.body))
```

> [!WARNING]
> Only pass markup you trust this way. Anything a user typed could inject scripts into your page.

<a name="rendering-fragments"></a>
## Rendering fragments

When a client needs only one part of a page, such as search results, render one of the view's blocks. One view then serves both the whole page and the part:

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

```rust
pub async fn index(users: Inject<Users>, request: Request) -> View {
    let users = users.search(request.query("q").unwrap_or_default()).await;

    view("users.index", data! { users })
        .fragment_if(request.query("fragment").as_deref() == Some("results"), "results")
}
```

Here, `/users?q=Alice` returns the whole page and `/users?q=Alice&fragment=results` returns only the `results` block. Use `.fragment("results")` when a handler always returns the block.

<a name="reloading-views"></a>
## Reloading views

In [debug mode](configuration.md), Laravel Omega reads views every time they render, so your edits show up when you refresh. Otherwise, it compiles each view on its first render and keeps it until the application restarts.

<a name="views-from-packages"></a>
## Views from packages

A package embeds its views in the binary with `laravel::embed!` and registers them under a namespace through `app.views()` in its service provider's `register` method:

```rust
fn register(&self, app: &mut Registrar) {
    app.views().namespace("billing", laravel::embed!("resources/views"));
}
```

A package's view names start with its namespace, so `billing::invoice` is the package's `resources/views/invoice.html`. To customize one, put your own version in `resources/views/vendor/billing`, which Laravel Omega checks first.

Embedding puts the views in a deployed binary, which ships without its dependencies' sources. In [debug mode](#reloading-views), Laravel Omega reads them from the package's directory while it exists, so package authors see their edits without a rebuild.

`namespace` also takes a directory, such as `views.namespace("mail", "resources/mail")`, for your own views that live outside `resources/views`.

<a name="testing-views"></a>
## Testing views

In your [HTTP tests](testing.md), assert which view a response rendered, and with what data:

```rust
app.get("/users")
    .await
    .assert_view_is("users.index")
    .assert_view_has("users.0.name", "Taylor")
    .assert_view_missing("errors");
```

`assert_view_has` takes a dot-notation key, such as `users.0.name`, and compares the view's own serialized data, not data [shared](#sharing-data-with-all-views) with every view.

<a name="other-template-engines"></a>
## Other template engines

The engine registered for a view's file extension renders that view. MiniJinja renders `.html` views. A package may add an engine for another extension, such as `.tera`, by implementing `laravel::view::Engine`:

```rust
use laravel::view::{Engine, Html, Template};

pub struct Tera { /* ... */ }

impl Engine for Tera {
    fn render(&self, template: &Template<'_>) -> laravel::Result<Html> {
        // Render `template.source()?` with `template.data()`, and only
        // `template.block()` when one is asked for.
    }
}
```

Register it in a provider's `register` method with `app.views().engine("tera", Tera::new())`. When a view name has no extension, such as `users.index`, Laravel Omega tries the most recently added engine's extension first. You may register MiniJinja for other extensions too, such as `views.engine("jinja", MiniJinja::new())`.

An engine receives everything it needs through `Template`:

- `source()` is the template itself. Read templates through it, and the templates they refer to through `ViewFile::contents`, never from `path()`, because package views are embedded in the binary.
- `data()` is the view's data with shared data merged in. `data_layers()` gives the application, request, and view layers separately, for engines that can layer them without copying.
- `finder()` finds the templates a template refers to by view name, and lists the view directories and namespaces.
- `markup()` is the markup given with `with_html`, which the engine must display unescaped.
- `session()` is the request's session, for the engine's own `session(..)` helper, on routes that start one.
- `debug()` says whether to reread templates on every render.

Report template errors as `laravel::view::TemplateError`, with the file, line, and contents, so the [debug page](errors.md#debug-mode) shows the source around the line, even for embedded views:

```rust
TemplateError::new(message, template.path()).line(line).contents(template.source()?)
```

Engines should also offer Laravel Omega's helpers in their own syntax: `laravel::view::vite`, `laravel::view::vite_react_refresh`, `laravel::view::js`, `laravel::url::to`, `laravel::url::vendor_asset`, `laravel::session::csrf_token`, `laravel::session::csrf_field`, the session's values and old input from `template.session()`, and `laravel::view::Attributes` for components' attributes.

To drop MiniJinja entirely, turn off Laravel Omega's default features and keep the ones you use: `laravel-omega = { path = "../omega-framework", default-features = false, features = ["inertia"] }`.
