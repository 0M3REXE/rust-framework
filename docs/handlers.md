# Handlers

- [Introduction](#introduction)
- [Writing handlers](#writing-handlers)
    - [Basic handlers](#basic-handlers)
    - [Handlers and routes](#handlers-and-routes)
- [Handler arguments](#handler-arguments)

<a name="introduction"></a>
## Introduction

Instead of writing all of your request handling in your route files, you may organize it in handlers. A handler is an async function that handles a request, and related handlers live together in a module, such as `users`. Your route files then stay a short list of URIs, and each handler gets a name you can [link to](routing.md#routes-are-identified-by-their-handlers). The application skeleton keeps these modules in `src/http/handlers`.

<a name="writing-handlers"></a>
## Writing handlers

<a name="basic-handlers"></a>
### Basic handlers

Here's a module with handlers for listing, showing, and creating users. Each handler asks for what it needs through its arguments, such as the user that the route names or the validated form, and returns a [response](responses.md):

```rust
// src/http/handlers/users.rs
use laravel::inertia::{self, Response, props};
use laravel::model::{Fill, create};
use laravel::prelude::*;
use laravel::validation::{Valid, Validate};

use crate::models::User;

#[derive(Deserialize, Validate, Fill)]
#[fills(User)]
#[validate(anyone)]
pub struct NewUser {
    #[validate(required, max_length = 255)]
    pub name: String,
    #[validate(required, email)]
    pub email: String,
    #[validate(required, min_length = 8)]
    pub password: String,
}

pub async fn index() -> laravel::Result<Response> {
    let users = User::all().await?;

    inertia::render("Users/Index", props! { users })
}

pub async fn show(user: User) -> laravel::Result<Response> {
    inertia::render("Users/Show", props! { user })
}

pub async fn store(Valid(input): Valid<NewUser>) -> laravel::Result<Redirect> {
    let user = create!(User { ..input }).await?;

    Ok(Redirect::route(show, &user))
}
```

`show` takes the [user that the route names](models.md#route-model-binding), and a user that doesn't exist gets a `404` page. A handler that returns `laravel::Result` may use `?` on any error, and Laravel Rust [renders](errors.md) the error as a response.

Declare the module in `src/http/handlers/mod.rs`:

```rust
pub mod users;
pub mod welcome;
```

<a name="handlers-and-routes"></a>
### Handlers and routes

Point a route at a handler by its path:

```rust
use crate::http::handlers::users;

pub fn routes(route: &mut Router) {
    route.get("/users", users::index);
    route.get("/users/{user}", users::show);
    route.post("/users", users::store);
}
```

When a request matches the route's URI, Laravel Rust calls the handler with the arguments it asks for. Routes are identified by their handlers, so `laravel::url::route(users::show, 1)` links to the second route.

A module with handlers named `index`, `create`, `store`, `show`, `edit`, `update`, and `destroy` is a resource, and `resource!(users)` registers all of them. See [Resource routes](routing.md#resource-routes).

<a name="handler-arguments"></a>
## Handler arguments

A handler asks for what it needs through its arguments, which are extractors. Laravel Rust builds each one from the request before it calls your handler. These are the most common:

| Argument | What it is |
| --- | --- |
| `Request` | The [request](requests.md), with its input and its [session](session.md). It reads the body, so it must be the last argument. |
| `Valid<T>` | Input [validated](validation.md) into `T`. It reads the body too, so it must be the last argument. |
| `Session` | The request's [session](session.md), on routes in the `web` group. |
| `Inject<T>` | A [service](container.md) from the container. |
| `Section<T>` | A [config section](configuration.md#your-own-config-sections) of your own. |
| `Inertia` | The request's [Inertia](inertia.md), for page options beyond `inertia::render`. |
| `Params<T>` | The [route parameters](routing.md#route-parameters). |
| `Json<T>` | A JSON body, deserialized into `T`. It reads the body, so it must be the last argument. Input that doesn't fit `T` gets a `422` that names the field. |

Any Axum extractor works too. Prefer the ones above to Axum's `Query` and `Form`, though: those reject bad input with a plain-text response that skips your [error handler](errors.md). For validation errors that redirect back to the form or render as JSON, use `Valid<T>`, or read the input with `request.parse()` or `request.get(..)`.

When a function can't handle requests, registering its route fails to compile with "this function can't handle requests". The usual cause is an argument that reads the body, such as `Request` or `Valid<T>`, before another argument. To find the argument that's wrong, add `#[debug_handler]` to the handler:

```rust
use laravel::routing::debug_handler;

#[debug_handler]
pub async fn update(request: Request, session: Session) -> Redirect {
    // ...
}
```

The compiler then points at `Request` and says it can't come before the last argument. You may leave `#[debug_handler]` on, because its checks run only at compile time.
