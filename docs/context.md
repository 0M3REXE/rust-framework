# The context

- [Introduction](#introduction)
- [What needs a request](#what-the-context-holds)
- [Memoizing with once](#memoizing-with-once)
    - [Keyed values](#keyed-values)
    - [Once closures](#once-closures)
- [Adding values](#adding-values)
- [Working outside a request](#working-outside-a-request)
- [Spawned tasks](#spawned-tasks)
- [Outside the application](#outside-the-application)

<a name="introduction"></a>
## Introduction

Laravel Rust keeps track of the work at hand for you, so helpers such as `laravel::config`, `laravel::url::route`, and `laravel::resolve` never ask you to pass the application or the request. They read the current context, which holds the application's configuration, routes, and services, along with values for the current request or command.

That means any function in your application may build a URL or resolve a service, without threading the application through its arguments:

```rust
use crate::http::handlers::users;
use crate::models::User;

pub fn profile_url(user: &User) -> laravel::Result<String> {
    laravel::url::route(users::show, user.id)
}
```

Each request and console command runs in its own context, and so do your jobs, listeners, and scheduled tasks. Tests and other code may run in one with [`app.scope(..)`](#working-outside-a-request).

<a name="what-the-context-holds"></a>
## What needs a request

Most helpers need only the application, so they work in any context: in a request, a command, a job, or a test. A few need an actual request:

| Helper | Works in |
| --- | --- |
| `laravel::cookie`'s functions | Requests only |
| `laravel::session::csrf_token`, `laravel::session::csrf_field` | Routes in the `web` group, which start the session |
| `laravel::url::route`, `laravel::url::to` | Any context. URLs start with the request's host, or `APP_URL` outside a request |
| `Redirect::back` | Any context. Outside a request, it goes to the home page |

<a name="memoizing-with-once"></a>
## Memoizing with once

Sometimes several parts of a request need the same value, such as a count that both the handler and a shared Inertia prop show. Rather than query it twice, mark an async function with `#[laravel::once]`. Its body runs once per request, and later calls get a copy of the first result. You may put these functions in any module, such as `src/models/mod.rs`, next to your models:

```rust
use crate::models::User;

#[laravel::once]
pub async fn user_count() -> laravel::Result<u64> {
    User::query().count().await
}
```

The body runs only once, even when several callers ask at the same time, and the next request starts fresh. Every caller gets a clone of the value, so the value must implement `Clone`. Return an `Arc` if the value is large. `once` remembers an error like any other result.

<a name="keyed-values"></a>
### Keyed values

When the value depends on arguments, the arguments are its key. Each distinct argument gets its own value, computed once per request:

```rust
use crate::models::User;

#[laravel::once]
pub async fn find_user(id: i64) -> laravel::Result<Option<User>> {
    User::find(id).await
}
```

Arguments must be owned values that can be hashed, such as an `i64` or a `String`, not a `&str`. The function can't be generic or take `self`.

<a name="once-closures"></a>
### Once closures

To memoize a value in the middle of a function, use the `laravel::once` and `laravel::once_for` functions. Both take a closure, and `once_for` also takes the key:

```rust
use crate::models::User;

pub async fn find_user(id: i64) -> laravel::Result<Option<User>> {
    laravel::once_for(id, async |id| User::find(id).await).await
}
```

> [!NOTE]
> The closures you pass to `once` and `once_for` can't capture variables, and a closure that captures one doesn't compile. Pass whatever the value depends on as the key instead.

<a name="adding-values"></a>
## Adding values

The context can also hold your own values, such as the tenant a request is for. Every log message written in the context carries them, so you can find every line a tenant's request logged:

```rust
laravel::context::add("tenant", "acme");

let tenant: Option<String> = laravel::context::get("tenant");
```

See [Adding context](logging.md#adding-context) in the logging guide for more, including hidden values that stay out of your logs.

<a name="working-outside-a-request"></a>
## Working outside a request

`app.scope(..)` runs an async closure inside the application without a request, booting the application first if needed. Inside a scope, URLs start with your `APP_URL`, and `once` remembers values until the scope ends.

[Application tests](testing.md#unit-and-application-tests) with an `Application` argument already run in a scope, so they can call your helpers directly:

```rust
use app::models::User;
use laravel::model::create;
use laravel::testing::prelude::*;

#[laravel::test]
async fn users_are_found_by_id(_app: Application) -> laravel::Result<()> {
    let user = create!(User { name: "Taylor", email: "taylor@laravel.com", password: "password" }).await?;

    let found = app::models::find_user(user.id).await?;

    assert_eq!(found.map(|found| found.email), Some(user.email));

    Ok(())
}
```

<a name="spawned-tasks"></a>
## Spawned tasks

A task you spawn with `tokio::spawn` doesn't have a context, so helpers inside it panic. Use [`laravel::task::spawn`](tasks.md#spawned-tasks) instead. It carries the current context and tracing span into the new task:

```rust
let handle = laravel::task::spawn(async {
    laravel::url::to("/users")
});

let url = handle.await?;
```

The spawned task shares the context, so `once` still computes each value only once, and the task's log messages carry the values you've [added](#adding-values). See [Concurrency and tasks](tasks.md) for running work concurrently and in the background.

<a name="outside-the-application"></a>
## Outside the application

Calling one of these helpers outside the application, such as in a task spawned with `tokio::spawn`, is a bug in your code. The helper panics and names itself:

```text
`laravel::url::to()` can only be used inside the application: while it handles a request or runs a command, in `Application::scope`, or in a task spawned with `laravel::task::spawn`
```

A test without an `Application` argument has no context either. If the code it calls uses these helpers, give the test an `Application` argument.
