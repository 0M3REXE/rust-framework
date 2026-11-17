# Service Container

- [Introduction](#introduction)
- [Registering services](#registering-services)
    - [Registering services in `src/app.rs`](#registering-services-in-app)
    - [Building a fresh service each time](#building-a-fresh-service-each-time)
    - [Depending on other services](#depending-on-other-services)
    - [Trait contracts](#trait-contracts)
    - [Replacing a service](#replacing-a-service)
    - [Registering services with attributes](#service-functions)
    - [Services built from their fields](#services-built-from-their-fields)
- [Using services](#using-services)
    - [In handlers](#in-handlers)
    - [Anywhere else](#anywhere-else)
    - [When the application boots](#when-the-application-boots)
- [Services are shared](#services-are-shared)
    - [Changing a service's state](#changing-a-services-state)
    - [Locks and `.await`](#locks-and-await)
- [When something goes wrong](#when-something-goes-wrong)
- [Swapping services in tests](#swapping-services-in-tests)

<a name="introduction"></a>
## Introduction

Most applications have values they build once and use everywhere: a client for your payment provider, a calculator that knows your tax rates, or a cache of settings loaded from the database. Building one in every handler is wasteful, and passing it through every function is tedious. The service container holds values like these. You register a service once, Laravel builds it the first time something needs it, and every handler that asks for it by type gets the same instance.

Many Rust frameworks keep shared values in a single application state struct, such as Axum's `State`, which every handler receives whole. Laravel registers each service on its own instead. A handler asks for just the services it uses, such as `Inject<Stripe>`, and a service that nothing asks for is never built.

A handler that takes `Inject<Stripe>` doesn't need to know where the API key comes from or how the client is built. And in tests, you may [swap the service](#swapping-services-in-tests) for a fake without changing the handler.

Laravel registers its own services, such as the database, the cache, and the mailer, and you reach them through helpers such as `laravel::mail::to(..)`. You'll use the container for the services your application adds.

<a name="registering-services"></a>
## Registering services

Say your application charges cards through Stripe. The client needs your Stripe key, which a [configuration section](configuration.md#your-own-config-sections) reads from the environment. This file defines the client and its configuration section:

```rust
// src/services/stripe.rs
use laravel::config::Section;
use laravel::http::client;

#[derive(Clone, Section)]
pub struct StripeConfig {
    #[env("STRIPE_KEY", required)]
    pub key: String,
}

pub struct Stripe {
    key: String,
}

impl Stripe {
    pub fn new(key: &str) -> Self {
        Self { key: key.to_owned() }
    }

    pub async fn charge(&self, cents: u64) -> laravel::Result<()> {
        client::post("https://api.stripe.com/v1/payment_intents")
            .token(&self.key)
            .form([("amount", cents.to_string()), ("currency", "usd".to_owned())])
            .await?;

        Ok(())
    }
}
```

<a name="registering-services-in-app"></a>
### Registering services in `src/app.rs`

Register the service in `src/app.rs` with `with_services`. `singleton` registers an async factory that runs the first time something asks for the service:

```rust
// src/app.rs
use laravel::Application;
use laravel::foundation::ApplicationBuilder;

use crate::services::stripe::{Stripe, StripeConfig};

pub fn configure() -> ApplicationBuilder {
    Application::configure().with_services(|app| {
        app.singleton(async |app| {
            let key = &app.config().section::<StripeConfig>().key;

            Ok(Stripe::new(key))
        });
    })
}
```

Any handler can now take an `Inject<Stripe>`. The factory receives the container, so it may read your configuration with `app.config()`. It returns a `laravel::Result`, so you may use `?`. If it fails, the code that asked gets the error, and the next request tries again.

When a service needs nothing from your configuration or other services, you may build it yourself and register the finished value with `instance`. This `Pricing` calculator only needs your tax rate:

```rust
// src/app.rs
use crate::services::pricing::Pricing;

app.instance(Pricing::new(0.07));
```

Handlers then take `Inject<Pricing>`, the same as for a service built by a factory. To build a new service every time something asks for it, use `bind`, as [Building a fresh service each time](#building-a-fresh-service-each-time) describes.

> [!NOTE]
> Register the service itself, such as `Stripe`, rather than an `Arc<Stripe>`. The container already shares one instance, and `Inject<Stripe>` looks for it under `Stripe`. Keep `Arc<T>` for the fields of services that [depend on other services](#depending-on-other-services).

<a name="building-a-fresh-service-each-time"></a>
### Building a fresh service each time

`singleton` builds one service and shares it with every request, which suits a payment client or anything else that works the same for every request. When a service needs something from the current request, such as the tenant or the logged-in user, register it with `bind` instead. Its factory runs every time something asks for the service, inside the request that asks, so it may read that request's [context values](context.md#context-values). This `TenantReports` service is built for the tenant the current request belongs to:

```rust
// src/app.rs
use laravel::context;

use crate::services::reports::TenantReports;

app.bind(async |_app| {
    let tenant: Option<String> = context::get("tenant");

    Ok(TenantReports::new(tenant))
});
```

For a [trait contract](#trait-contracts), use `bind_as`. To register a fresh-each-time service next to its code instead of in `src/app.rs`, use the [`#[bind]` attribute](#service-functions).

<a name="depending-on-other-services"></a>
### Depending on other services

Services often need other services. A checkout, for example, needs Stripe to take payments. Keep the other service in an `Arc<T>` field:

```rust
// src/services/checkout.rs
use std::sync::Arc;

use crate::services::stripe::Stripe;

pub struct Checkout {
    stripe: Arc<Stripe>,
}

impl Checkout {
    pub fn new(stripe: Arc<Stripe>) -> Self {
        Self { stripe }
    }

    pub async fn pay(&self, cents: u64) -> laravel::Result<()> {
        self.stripe.charge(cents).await
    }
}
```

In the factory, resolve the other service from the container. `resolve` returns it as an `Arc<T>`, ready to keep in a field:

```rust
// src/app.rs
app.singleton(async |app| {
    let stripe = app.resolve::<Stripe>().await?;

    Ok(Checkout::new(stripe))
});
```

`Checkout` shares the same `Stripe` as every handler that takes `Inject<Stripe>`. A factory resolves only what it asks for, so a service it doesn't need this time, such as a fraud check that only some configurations turn on, is never built.

<a name="trait-contracts"></a>
### Trait contracts

When you'd like code to use a service without naming its implementation, register the service under a trait contract. Code that uses it asks for `Inject<dyn Billing>`, so moving from Stripe to Paddle changes one registration and no handlers.

Rust can't call `async fn` trait methods through `dyn Trait`, so add the `async-trait` crate to your `Cargo.toml` and put `#[async_trait]` on the trait and on each implementation:

```toml
[dependencies]
async-trait = "0.1"
```

Define the trait, and implement it for `Stripe`:

```rust
// src/services/billing.rs
use async_trait::async_trait;

use crate::services::stripe::Stripe;

#[async_trait]
pub trait Billing: Send + Sync {
    async fn charge(&self, cents: u64) -> laravel::Result<()>;
}

#[async_trait]
impl Billing for Stripe {
    async fn charge(&self, cents: u64) -> laravel::Result<()> {
        Stripe::charge(self, cents).await
    }
}
```

Then register the contract with `singleton_as`, next to `Stripe`. Its factory resolves `Stripe` and returns it as an `Arc<dyn Billing>`, so `Inject<Stripe>` and `Inject<dyn Billing>` share the same instance:

```rust
// src/app.rs
use std::sync::Arc;

use crate::services::billing::Billing;

app.singleton_as(async |app| {
    Ok(app.resolve::<Stripe>().await? as Arc<dyn Billing>)
});
```

Registering `Stripe` alone doesn't register the contract, because the container never binds a struct's traits on its own. For a value you've already built, use `instance_as`.

<a name="replacing-a-service"></a>
### Replacing a service

Registering the same type again replaces the earlier registration. Your application's services register after every package's, so you may replace a package's service, such as a `Stripe` client from a billing package, with your own:

```rust
// src/app.rs
Application::configure().with_services(|app| {
    app.instance(Stripe::new("sk_test_..."));
})
```

<a name="service-functions"></a>
### Registering services with attributes

As your application adds services, `src/app.rs` grows a factory for each one. The `#[singleton]` and `#[bind]` attributes let you register a service next to its code instead. Mark an async function with `#[singleton]`, and it becomes the factory for the service it returns. The function takes what the service needs as arguments, the same way a handler does: configuration sections as `Section<T>`, and other services as `Inject<T>`.

This function registers the same `Stripe` service, from `src/services/stripe.rs`:

```rust
// src/services/stripe.rs
use laravel::container::singleton;

#[singleton]
async fn stripe(config: Section<StripeConfig>) -> laravel::Result<Stripe> {
    Ok(Stripe::new(&config.key))
}
```

To [build a fresh service each time](#building-a-fresh-service-each-time) something asks for it, use `#[bind]` instead:

```rust
// src/services/reports.rs
use laravel::container::bind;

#[bind]
async fn tenant_reports() -> laravel::Result<TenantReports> {
    Ok(TenantReports::new(laravel::context::get("tenant")))
}
```

Laravel finds these services on its own, so you don't register them in `src/app.rs`. They may live in any module, as long as the module is declared, such as with `pub mod services;` in `src/lib.rs`. Rust only compiles declared modules, so Laravel never sees a service in a file you haven't declared.

To register the service under a [trait contract](#trait-contracts) too, name it with `as`, as in `#[singleton(as = dyn Billing)]`. Give each type one attribute. If two register the same type, the application doesn't start.

<a name="services-built-from-their-fields"></a>
### Services built from their fields

When a service only holds other services, configuration, and state of its own, you may put the attribute on the struct and skip the function. Mark each field the container should fill with `#[inject]`. Every other field starts from its type's `Default`:

```rust
// src/services/checkout.rs
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use laravel::container::singleton;

use crate::services::stripe::Stripe;

#[singleton]
pub struct Checkout {
    #[inject]
    stripe: Arc<Stripe>,
    orders: AtomicU64,
}
```

An `#[inject]` field may hold another service, as `Arc<T>` or `Inject<T>`, or a configuration section, as `Section<T>`. A field without `#[inject]`, such as this order count, suits state the service [changes as it's used](#changing-a-services-state). `#[bind]` and the `as` option work on structs the same way.

<a name="using-services"></a>
## Using services

<a name="in-handlers"></a>
### In handlers

Handlers take an `Inject<T>` argument, which dereferences to the service:

```rust
use laravel::prelude::*;

use crate::services::stripe::Stripe;

pub async fn store(stripe: Inject<Stripe>) -> laravel::Result<Redirect> {
    stripe.charge(2_000).await?;

    Ok(Redirect::back())
}
```

[Middleware functions](middleware.md#middleware-arguments), [jobs](queues.md), [listeners](events.md), and [console commands](console.md) take services as `Inject<T>` arguments the same way.

<a name="anywhere-else"></a>
### Anywhere else

Code without handler arguments, such as a scheduled task or the closure given to [`once`](context.md#memoizing-with-once), can call `laravel::resolve`. Resolving may build the service, so `.await` it:

```rust
use crate::services::stripe::Stripe;

pub async fn charge_monthly_fee() -> laravel::Result<()> {
    let stripe = laravel::resolve::<Stripe>().await?;

    stripe.charge(1_000).await
}
```

`laravel::resolve` works anywhere your application runs: in requests, commands, jobs, boot hooks, and [`Application::scope`](context.md#working-outside-a-request).

<a name="when-the-application-boots"></a>
### When the application boots

Laravel builds each service the first time something uses it, not when the application boots. If a factory fails, such as when its server is down, the first request that needs the service fails. To build a service at boot instead, resolve it in a `booted` callback in `src/app.rs`. The callback runs once, after every package's provider boots, and an error from it stops the application from booting:

```rust
// src/app.rs
use laravel::Application;

use crate::services::stripe::Stripe;

Application::configure().booted(async |app| {
    app.resolve::<Stripe>().await?;

    Ok(())
})
```

<a name="services-are-shared"></a>
## Services are shared

A singleton is shared by every request, and requests run on many threads at once. `Inject<T>` gives you a shared reference, so you can read a service's fields but not assign them. Pass the current user and other per-request values to a service's methods instead of storing them in its fields.

<a name="changing-a-services-state"></a>
### Changing a service's state

When a service needs state that changes, give it fields you can change through a shared reference. Use an atomic for a number, and put anything else behind a `Mutex`:

```rust
// src/services/visits.rs
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use laravel::container::singleton;

#[singleton]
pub struct Visits {
    count: AtomicU64,
    pub recent: Mutex<Vec<String>>,
}

impl Visits {
    pub fn record(&self, path: &str) {
        self.count.fetch_add(1, Ordering::Relaxed);

        self.recent.lock().unwrap().push(path.to_owned());
    }
}
```

`record` takes `&self`, not `&mut self`, so any request can call it. Database pools and HTTP clients already handle concurrent use, so services that hold them need nothing extra.

<a name="locks-and-await"></a>
### Locks and `.await`

Release a `Mutex` lock before you `.await`. A handler that holds the standard library's lock across an `.await` doesn't compile, and the error points at the route that registers it: "this function can't handle requests". If you see that error, add [`#[laravel::routing::debug_handler]`](handlers.md#when-a-function-cant-handle-requests) to the handler, and the compiler names the lock and the `.await` it's held across. To fix it, move the lock into a block of its own:

```rust
use laravel::http::client;
use laravel::prelude::*;

use crate::services::visits::Visits;

pub async fn show(visits: Inject<Visits>, request: Request) -> laravel::Result<Redirect> {
    {
        let mut recent = visits.recent.lock().unwrap();
        recent.push(request.path().to_owned());
    } // The lock is released here, before anything is awaited.

    client::post("https://analytics.example.com/visits")
        .json(json!({ "path": request.path() }))
        .await?;

    Ok(Redirect::back())
}
```

If you need to `.await` while you hold the lock, use an async lock such as `tokio::sync::Mutex` instead.

<a name="when-something-goes-wrong"></a>
## When something goes wrong

When the container can't build a service, its error says why:

- **A service is missing.** "there's no `Database` service, which `Orders` needs: register it with a `#[singleton]` function, `app.singleton(..)` or `app.instance(..)`". Check that the module holding the service is declared in `src/lib.rs`.
- **Services depend on each other in a cycle.** "`A` depends on itself: A → B → A".
- **A factory fails or panics.** The error names the service, and keeps the factory's own error and [status](errors.md#errors-with-their-own-status).

For an `Inject<T>` argument, the request responds with a server error, and Laravel [reports](errors.md#reporting-errors) the error. `laravel::resolve` returns the error, and a boot hook that fails stops the application from booting.

<a name="swapping-services-in-tests"></a>
## Swapping services in tests

In a test, you'll often want a fake in place of a real service, such as a billing service that records charges instead of making them. `swap` registers a fake in place of the application's service and returns a handle for your assertions. For a [trait contract](#trait-contracts), keep your own handle to the fake and swap it in with `swap_as`. The testing guide's [swapping services](testing.md#swapping-services) section walks through both, from writing the fake to asserting on what it recorded.

Everything that resolves the service from then on receives the fake, so swap a service before the requests that use it.
