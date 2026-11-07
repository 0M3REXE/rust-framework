# Service container

- [Introduction](#introduction)
- [Registering services](#registering-services)
    - [Service functions](#service-functions)
    - [Depending on other services](#depending-on-other-services)
    - [Services built from their fields](#services-built-from-their-fields)
    - [Registering services in `src/app.rs`](#registering-services-in-app)
    - [Trait contracts](#trait-contracts)
    - [Replacing a service](#replacing-a-service)
- [Using services](#using-services)
    - [In handlers](#in-handlers)
    - [Anywhere else](#anywhere-else)
    - [When the application boots](#wiring-services-together)
- [Services are shared](#services-are-shared)
    - [Changing a service's state](#changing-a-services-state)
    - [Locks and `.await`](#locks-and-await)
- [Swapping services in tests](#swapping-services-in-tests)
- [When something goes wrong](#when-something-goes-wrong)

<a name="introduction"></a>
## Introduction

The service container holds your application's services: the API clients, connection pools, and other long-lived values your code shares. You register a service once. Laravel Rust builds it the first time something needs it, then hands the same instance to every handler that asks for it by type.

The container keeps your handlers simple. A handler asks for `Inject<Stripe>`, and doesn't need to know where the API key comes from or how the client is built. In tests, you can [swap the service](#swapping-services-in-tests) for a fake without touching the handler.

Laravel Rust's own services, such as the database, the cache, and the mailer, are already registered, and you reach them through helpers such as `laravel::mail::to(..)`. You'll use the container for the services your application adds.

<a name="registering-services"></a>
## Registering services

<a name="service-functions"></a>
### Service functions

Most services are best written as service functions. Mark an async function with `#[singleton]`, and it becomes the factory of the service it returns. Its arguments are what the service needs, just like a handler's: config sections as `Section<T>`, and other services as `Inject<T>`.

You may put service functions anywhere in your application, such as a `src/services/` module. This file defines a Stripe client, the config section it reads, and the service function that builds it:

```rust
// src/services/stripe.rs
use laravel::config::Section;
use laravel::container::singleton;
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

#[singleton]
async fn stripe(config: Section<StripeConfig>) -> laravel::Result<Stripe> {
    Ok(Stripe::new(&config.key))
}
```

That's all. Laravel Rust finds every service function in your application, so there's nothing to add to `src/app.rs`, and any handler can now take an `Inject<Stripe>`. Declare the module in `src/lib.rs` with `mod`, or Rust won't compile it and the function won't be found.

The function runs the first time something asks for `Stripe`. If it fails, whatever asked for the service gets the error, and the next request tries again. A client that couldn't connect during a brief outage recovers on its own.

<a name="depending-on-other-services"></a>
### Depending on other services

Services often need other services. A checkout needs Stripe to take payments, for example. Take the other service as an `Inject<T>` argument, and keep it in an `Arc<T>` field. `.into()` turns the one into the other:

```rust
// src/services/checkout.rs
use std::sync::Arc;

use laravel::container::{Inject, singleton};

use crate::services::stripe::Stripe;

pub struct Checkout {
    stripe: Arc<Stripe>,
    pub currency: String,
}

impl Checkout {
    pub async fn pay(&self, cents: u64) -> laravel::Result<()> {
        self.stripe.charge(cents).await
    }
}

#[singleton]
async fn checkout(stripe: Inject<Stripe>) -> laravel::Result<Checkout> {
    Ok(Checkout {
        stripe: stripe.into(),
        currency: "usd".to_owned(),
    })
}
```

`Checkout` shares the same `Stripe` as every handler that takes `Inject<Stripe>`. A dependency registered as a [trait contract](#trait-contracts) works the same way, in an `Arc<dyn Billing>` field.

When the service needs the [container](#anywhere-else) itself, such as for a dependency that only some configurations use, take a `Container` argument and call its `resolve` method.

This version of `Checkout` runs fraud checks only when `CHECKOUT_FRAUD_CHECKS` is on. `FraudCheck` is another service of your own, and an application that leaves the checks off never builds it, so it doesn't need to register one:

```rust
// src/services/checkout.rs
use std::sync::Arc;

use laravel::config::Section;
use laravel::container::{Container, Inject, singleton};

use crate::services::fraud::FraudCheck;
use crate::services::stripe::Stripe;

#[derive(Clone, Section)]
pub struct CheckoutConfig {
    #[env("CHECKOUT_FRAUD_CHECKS", default = false)]
    pub fraud_checks: bool,
}

pub struct Checkout {
    stripe: Arc<Stripe>,
    fraud: Option<Arc<FraudCheck>>,
}

#[singleton]
async fn checkout(stripe: Inject<Stripe>, config: Section<CheckoutConfig>, container: Container) -> laravel::Result<Checkout> {
    let fraud = if config.fraud_checks {
        Some(container.resolve::<FraudCheck>().await?)
    } else {
        None
    };

    Ok(Checkout {
        stripe: stripe.into(),
        fraud,
    })
}
```

`resolve` returns the service as an `Arc<T>`, ready to keep in a field.

<a name="services-built-from-their-fields"></a>
### Services built from their fields

When a service only holds other services and config, you may skip the function. Derive `Service`, and the container builds the struct from its fields. It resolves each `Arc<T>` field as a service, and reads each `Section<T>` field from your configuration:

```rust
// src/services/checkout.rs
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use laravel::container::Service;

use crate::services::stripe::Stripe;

#[derive(Service)]
pub struct Checkout {
    stripe: Arc<Stripe>,
    #[service(default)]
    orders: AtomicU64,
}
```

A field marked `#[service(default)]` starts from its type's `Default`. Use it for state the service [changes as it's used](#changing-a-services-state). Laravel Rust finds derived services the same way it finds service functions.

Services are singletons by default: the container builds one and shares it. To build a fresh service each time something asks for it, such as a report that collects its own rows, add `#[service(transient)]` to the struct. A transient service's factory runs in the request that asks for it, so it may read the request's [context](context.md) and URL. A singleton is shared by every request, so its factory runs in a context of its own.

<a name="registering-services-in-app"></a>
### Registering services in `src/app.rs`

You may also register services in `src/app.rs` with `with_services`. This is handy when a value is ready right away, or when the configuration decides which service to build. `instance` registers a value, and `singleton` registers an async factory that runs the first time something asks for the service:

```rust
use laravel::Application;

use crate::services::stripe::{Stripe, StripeConfig};

Application::configure()
    .with_services(|app| {
        app.instance(Stripe::new("sk_test_..."));

        app.singleton(async |app| {
            let key = &app.config().section::<StripeConfig>().key;

            Ok(Stripe::new(key))
        });
    })
```

The factory sees the application's final configuration, and returns a `laravel::Result`, so you can use `?`. A factory that needs another service resolves it from the container it receives, as in `app.resolve::<Stripe>().await?`. To build the service anew each time instead, use `bind`.

Register the service itself, such as `Stripe`, rather than an `Arc<Stripe>`. The container already shares one instance, and `Inject<Stripe>` finds it. `Arc<T>` belongs only in the fields of services that [depend on other services](#depending-on-other-services).

<a name="trait-contracts"></a>
### Trait contracts

When you'd like to swap one implementation of a service for another, such as Stripe for Paddle, register the service as a trait contract. Code that uses the service then asks for `Inject<dyn Billing>`, and never names the implementation.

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

Then name the contract with `as` on Stripe's service function. `Inject<Stripe>` and `Inject<dyn Billing>` now share the same instance:

```rust
// src/services/stripe.rs
use crate::services::billing::Billing;

#[singleton(as = dyn Billing)]
async fn stripe(config: Section<StripeConfig>) -> laravel::Result<Stripe> {
    Ok(Stripe::new(&config.key))
}
```

A derived service takes the same option, as `#[service(as = dyn Billing)]`. In `src/app.rs`, use `singleton_as` or `instance_as` with a value cast to `Arc<dyn Billing>`. Registering `Stripe` alone doesn't register the contract, because the container never binds a struct's traits automatically.

<a name="replacing-a-service"></a>
### Replacing a service

Registering the same type again replaces it. Packages register their services first, then Laravel Rust registers your service functions and derived services, then your `with_services` callbacks run. So your application can always replace a package's service with its own:

```rust
.with_services(|app| {
    app.instance(Stripe::new("sk_test_..."));
})
```

Give each type one service function or derived service. Two for the same type stop the application from starting, and the startup error lists each conflict.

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

[Middleware functions](middleware.md#middleware-arguments) take services as arguments the same way.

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

<a name="wiring-services-together"></a>
### When the application boots

Configure a service completely in its factory, before returning it. Laravel Rust builds services when they're first used, not when the application boots. To build one at boot instead, so a failing factory stops the application rather than its first request, resolve it in a `booted` callback in `src/app.rs`. The callback runs once, after every package's provider boots:

```rust
use laravel::Application;

use crate::services::stripe::Stripe;

Application::configure()
    .booted(async |app| {
        app.resolve::<Stripe>().await?;

        Ok(())
    })
```

An error from a `booted` callback stops the application from booting.

<a name="services-are-shared"></a>
## Services are shared

Every request shares a singleton, on many threads at once. `Inject<T>` lets you read a service, but not change its fields. Pass the current user and other per-request values into a service's methods, rather than storing them in fields of a shared service.

<a name="changing-a-services-state"></a>
### Changing a service's state

When a service needs state that changes, give it fields you can change through a shared reference. Use an atomic for a number, and put anything else behind a `Mutex`:

```rust
// src/services/visits.rs
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use laravel::container::Service;

#[derive(Service)]
pub struct Visits {
    #[service(default)]
    count: AtomicU64,
    #[service(default)]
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

Release a `Mutex` lock before you `.await`. A handler that holds the standard library's lock across an `.await` doesn't compile, and the error points at the route that registers it: "this function can't handle requests". If you see that error, add [`#[laravel::routing::debug_handler]`](handlers.md#handler-arguments) to the handler, and the compiler names the lock and the `.await` it's held across. Move the lock into a block of its own:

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

If you need to `.await` while holding the lock, use an async lock such as `tokio::sync::Mutex` instead.

<a name="swapping-services-in-tests"></a>
## Swapping services in tests

In a test, you'll often want a fake in place of a real service, such as a billing service that records charges instead of making them. `swap` registers a service in place of the application's, and returns a handle for your assertions. For a [trait contract](#trait-contracts), keep a handle to the fake and swap it in with `swap_as`:

```rust
use std::sync::{Arc, Mutex};

use app::services::billing::Billing;
use async_trait::async_trait;
use laravel::testing::prelude::*;

#[derive(Default)]
struct FakeBilling {
    charges: Mutex<Vec<u64>>,
}

#[async_trait]
impl Billing for FakeBilling {
    async fn charge(&self, cents: u64) -> laravel::Result<()> {
        self.charges.lock().unwrap().push(cents);

        Ok(())
    }
}

#[laravel::test]
async fn checkout_charges_the_customer(app: Application) {
    let billing = Arc::new(FakeBilling::default());

    app.swap_as(Arc::clone(&billing) as Arc<dyn Billing>);

    app.post("/checkout").await.assert_redirect();

    assert_eq!(*billing.charges.lock().unwrap(), [2_000]);
}
```

Everything that resolves the service from then on receives the fake, so swap a service before the requests that use it.

<a name="when-something-goes-wrong"></a>
## When something goes wrong

When the container can't build a service, the error names the problem:

- **A service is missing.** "there's no `Database` service, which `Orders` needs: register it with a `#[singleton]` function, `app.singleton(..)` or `app.instance(..)`". Check that the service's module is declared in `src/lib.rs`.
- **Services depend on each other in a cycle.** "`A` depends on itself: A → B → A". A task that a factory spawns with `laravel::task::spawn` gets this error too when it resolves the service before the factory returns, since the factory might be waiting for the task.
- **A factory fails or panics.** The error names the service, and keeps the factory's own error and [status](errors.md#errors-with-their-own-status).

For an `Inject<T>` argument, the request responds with a server error, and Laravel Rust [reports](errors.md#reporting-errors) the error. `laravel::resolve` returns the error, and a boot hook that fails stops the application from booting.
