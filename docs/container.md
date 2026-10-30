# Service container

- [Introduction](#introduction)
- [How services are built](#how-services-are-built)
- [Registering services](#registering-services)
    - [Service functions](#service-functions)
    - [Services built from their fields](#services-built-from-their-fields)
    - [Discovering services](#discovering-services)
    - [Instances](#instances)
    - [Singletons](#singletons)
    - [Transient bindings](#transient-bindings)
    - [Depending on other services](#depending-on-other-services)
    - [Replacing a service](#replacing-a-service)
    - [Trait contracts](#trait-contracts)
    - [Choosing an implementation](#choosing-an-implementation)
- [Configuring and booting services](#wiring-services-together)
- [Using services](#using-services)
    - [In handlers](#in-handlers)
    - [Anywhere else](#anywhere-else)
    - [Outside the application](#outside-the-application)
- [Services are shared](#services-are-shared)
    - [Changing a service's state](#changing-a-services-state)
    - [Locks and `.await`](#locks-and-await)
- [Swapping services in tests](#swapping-services-in-tests)
- [When something goes wrong](#when-something-goes-wrong)

<a name="introduction"></a>
## Introduction

The service container keeps your application's services: the clients, connection pools, and other long-lived values your code shares. Register a service once, and Laravel Omega builds it when it's first needed and hands it to every handler that asks for it by type:

```rust
use laravel::container::Inject;

async fn checkout(stripe: Inject<Stripe>) -> laravel::Result<Redirect> {
    stripe.charge(2_000).await?;

    Ok(Redirect::back())
}
```

<a name="how-services-are-built"></a>
## How services are built

The container builds a service the first time something asks for it, and then shares it:

1. **Register.** Providers declare services on a `Registrar`. Next, Laravel Omega discovers your application's [service functions](#service-functions), and then your application's `with_services` callbacks run. Configuration is already final. The `Registrar` can't resolve services, so nothing is built yet.
2. **Resolve.** The first time anything resolves a singleton, its factory runs. Every later resolution, and every resolution made while the singleton is being built, receives the same instance. A [transient binding](#transient-bindings) runs its factory on every resolution instead.

Booting builds only what the [boot hooks](#wiring-services-together) resolve, so `route:list` and requests that never touch the database never build its client. A failing factory fails only the code that resolves the service, and the next resolution calls the factory again, so a service that couldn't connect during a brief outage recovers on its own.

<a name="registering-services"></a>
## Registering services

Write most services as [service functions](#service-functions), async functions that ask for what they need the way handlers do. Laravel Omega finds them automatically. For anything else, such as a service whose implementation depends on the configuration, register services on a `Registrar`: your application in `src/app.rs` with `with_services`, and a package in its [service provider's](providers.md) `register` method.

<a name="service-functions"></a>
### Service functions

Mark an async function with `#[singleton]`, and it becomes the factory of the service it returns. Its arguments are what the service needs, like a handler's: other services as `Inject<T>`, and config sections as `Section<T>`:

```rust
use laravel::config::Section;
use laravel::container::{Inject, singleton};

#[singleton]
async fn stripe(config: Section<StripeConfig>, http: Inject<HttpClient>) -> laravel::Result<Stripe> {
    Ok(Stripe::new(&config.key, http.into()))
}
```

There's nothing to add to `src/app.rs`, and handlers can now take an `Inject<Stripe>`. The function runs the first time something resolves `Stripe`, like any [singleton](#singletons). If it fails, Laravel Omega reports the error and tries again on the next resolution. The container resolves the arguments in order.

Put service functions anywhere in your application, such as `src/services/`, as long as their module is declared with `mod`. Laravel Omega finds them in your application's library, the crate that the skeleton's `Cargo.toml` names `app`. They're plain functions too, so you can call one yourself, such as in a test. Pass an `Inject<T>` argument as `Arc::new(service).into()`.

An argument can also be an `Arc<T>` for another service, or the `Container` itself for decisions made while building, such as a dependency that only some configurations need:

```rust
use laravel::config::Section;
use laravel::container::{Container, singleton};

#[singleton]
async fn search(config: Section<SearchConfig>, app: Container) -> laravel::Result<Search> {
    let mut search = Search::new(&config.host);

    if config.log_queries {
        search.log_to(app.resolve::<QueryLog>().await?);
    }

    Ok(search)
}
```

To also register the service under a [trait contract](#trait-contracts), name it with `as`. The contract resolves to the same instance, so `Inject<Stripe>` and `Inject<dyn Billing>` share one client. Repeat `as` to register several contracts:

```rust
#[singleton(as = dyn Billing)]
async fn stripe(config: Section<StripeConfig>) -> laravel::Result<Stripe> {
    Ok(Stripe::new(&config.key))
}
```

<a name="services-built-from-their-fields"></a>
### Services built from their fields

For a service that holds other services, derive `Service`, and the container builds the struct from its fields. It resolves each `Arc<T>` or `Inject<T>` field as a service, and reads each `Section<T>` field from your configuration:

```rust
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use laravel::container::Service;

#[derive(Service)]
#[service(as = dyn Checkouts)]
pub struct Checkout {
    inventory: Arc<Inventory>,
    stripe: Arc<Stripe>,
    #[service(default)]
    orders: AtomicU64,
}
```

A field marked `#[service(default)]` starts from its type's `Default`. Use it for state that the service [changes as it's used](#changing-a-services-state). `#[service(as = ..)]` registers a trait contract. Laravel Omega finds derived services automatically, like service functions. Without `#[derive(Service)]`, a struct needs its own registration, even when its fields are services.

Derived services are singletons by default. Add `#[service(transient)]` to build a fresh service on every resolution:

```rust
use std::sync::{Arc, Mutex};
use laravel::container::Service;

#[derive(Service)]
#[service(transient)]
pub struct Report {
    database: Arc<Database>,
    #[service(default)]
    rows: Mutex<Vec<String>>,
}
```

You can combine `transient` and `as = dyn Trait` in one attribute. Each contract is then transient too, and every resolution of the type or a contract receives its own instance.

<a name="discovering-services"></a>
### Discovering services

Laravel Omega registers your application's service functions and derived services after every provider's services and before your `with_services` callbacks. So your application's services replace a package's, and `with_services` can still replace either.

Give each type and each trait contract one service function or derived service. Two in the same crate stop the application from starting, and the startup error lists each conflict.

Packages, and applications whose library isn't named `app`, opt in by calling `discover` in a service provider's `register`. `discover` also finds the crate's tagged [event listeners](events.md#discovering-tagged-listeners):

```rust
fn register(&self, app: &mut Registrar) {
    app.discover(env!("CARGO_CRATE_NAME"));
}
```

`discover` registers a package's services at the moment its provider calls it, so a later provider, or your application, can replace them.

<a name="instances"></a>
### Instances

If a service is ready to use right away, register the value with `instance`:

```rust
Application::configure()
    .with_services(|app| {
        app.instance(HttpClient::new());
    })
```

Don't wrap the value in an `Arc` yourself. Register `app.instance(Rules::default())`, not `Arc<Rules>`, and resolve `Rules`.

<a name="singletons"></a>
### Singletons

For a service that takes work to build, such as a database connection, register an async factory with `singleton`. The factory runs the first time something resolves the service, and it can read the application's final configuration:

```rust
app.singleton(async |app| {
    let url = &app.config().section::<DatabaseConfig>().url;

    Ok(Database::connect(url).await?)
});
```

The factory returns a `laravel::Result`, so you can use `?`. If it fails or panics, whatever resolved the service receives an error that names the service, and the next resolution calls the factory again. Because the factory can run again, it's an `Fn` closure, not `FnOnce`. A factory that uses a captured value clones it before its `async` block:

```rust
let settings = Arc::new(settings);

app.singleton(move |_| {
    let settings = Arc::clone(&settings);

    async move { Ok(Exporter::new(settings)) }
});
```

<a name="transient-bindings"></a>
### Transient bindings

Use `bind` when each consumer needs an independently initialized service, such as a report builder with its own accumulated rows:

```rust
app.bind(async |app| {
    let database = app.resolve::<Database>().await?;

    Ok(Report::new(database))
});
```

The factory has the same signature as a singleton factory. Every resolution runs it, including concurrent ones. For a trait contract, use `bind_as` with a factory returning `Arc<dyn Trait>`:

```rust
app.bind_as(async |app| {
    let database = app.resolve::<Database>().await?;

    Ok(Arc::new(Report::new(database)) as Arc<dyn Reports>)
});
```

Transient means per resolution, not per request. Two `Inject<Report>` arguments in one handler receive separate reports, but cloning an `Inject<T>` or `Arc<T>` shares that instance. Mutable fields still need [interior mutability](#changing-a-services-state).

A singleton that stores a transient dependency keeps the instance it received when it was built. Pools, reusable clients, and stateless services belong in singletons.

<a name="depending-on-other-services"></a>
### Depending on other services

A [service function](#service-functions) takes the services it depends on as arguments. A factory closure resolves them with its `Container`'s `resolve`, which returns an `Arc<T>` to store in an ordinary field:

```rust
app.singleton(async |app| {
    let database = app.resolve::<Database>().await?;

    Ok(Orders::new(database))
});
```

Cloning an `Arc<T>` gives you another handle to the same service, not a copy, so the service doesn't need `Clone`. A handler's `Inject<T>` converts to its `Arc<T>` with `.into()`. You can register services in any order, because resolving a service that isn't built yet builds it first. A factory whose dependencies lead back to its own service gets an error instead of waiting forever, whether it resolves through its `Container`, through `laravel::resolve`, or in a task it spawns.

<a name="replacing-a-service"></a>
### Replacing a service

Registering the same type again replaces it. Your application's `with_services` runs [last](#discovering-services), so it can always swap a package's service for its own. Tests can also [swap services](#swapping-services-in-tests) after the application has started:

```rust
.with_services(|app| {
    app.instance(Stripe::fake());
})
```

<a name="trait-contracts"></a>
### Trait contracts

To make a service swappable for a different implementation, register it as a trait contract. Code that uses the service then asks for `Inject<dyn Trait>`:

```rust
use std::sync::Arc;

use laravel::container::Registrar;
use laravel::foundation::ServiceProvider;
use laravel::prelude::*;

pub trait CacheStore: Send + Sync {
    fn get(&self, key: &str) -> Option<String>;
}

impl ServiceProvider for CacheProvider {
    fn register(&self, app: &mut Registrar) {
        app.singleton_as(async |_| {
            Ok(Arc::new(FileCache::new()) as Arc<dyn CacheStore>)
        });
    }
}

async fn greeting(cache: Inject<dyn CacheStore>) -> String {
    cache.get("greeting").unwrap_or_default()
}
```

`singleton_as` runs its factory on first resolution, like `singleton`. The factory returns an `Arc<T>`, and `singleton_as` registers it under `T`, so the service above is `dyn CacheStore`, not `Arc<dyn CacheStore>`.

Your application's `with_services` can replace the binding with another implementation. If that implementation is a singleton of its own, return its shared handle instead of building it twice:

```rust
.with_services(|app| {
    app.singleton(async |app| {
        Ok(RedisCache::connect(app.config()).await?)
    });
    app.singleton_as(async |app| {
        Ok(app.resolve::<RedisCache>().await? as Arc<dyn CacheStore>)
    });
})
```

The package's original factory never runs, and `RedisCache` and `dyn CacheStore` resolve to the same instance. Registering `RedisCache` alone doesn't replace the contract, because the container never binds a struct's traits automatically. A [service function](#service-functions) does the same in one place:

```rust
#[singleton(as = dyn CacheStore)]
async fn redis_cache(config: Section<RedisConfig>) -> laravel::Result<RedisCache> {
    RedisCache::connect(&config).await
}
```

For a value that's ready right away, use `instance_as`:

```rust
app.instance_as(Arc::new(MemoryCache::new()) as Arc<dyn CacheStore>);
```

| Registration | Input or factory result | Container key |
| --- | --- | --- |
| `instance` | `T` | `T` |
| `singleton` | `Result<T>` | `T` |
| `bind` | `Result<T>` | `T` |
| `instance_as` | `Arc<T>` | `T` |
| `singleton_as` | `Result<Arc<T>>` | `T` |
| `bind_as` | `Result<Arc<T>>` | `T` |

`instance(arc)` registers the value under its own type, `Arc<T>`. Use the `_as` methods when `T` itself should be the key.

Contracts work everywhere services do. Cloning an `Inject<dyn Trait>` shares the same service, so the trait doesn't need `Clone`. The trait must be usable as a trait object and be `Send + Sync + 'static`, so the methods you call through it can't have generic type parameters.

#### Async contracts

Rust can't call native `async fn` trait methods through `dyn Trait`. For async methods, use the `async-trait` crate. Laravel Omega doesn't re-export it, so add it to your own dependencies:

```toml
[dependencies]
async-trait = "0.1"
```

Then apply `#[async_trait]` to both the trait and each implementation:

```rust
use std::{collections::HashMap, sync::Arc};
use async_trait::async_trait;
use laravel::{Application, config::Env, container::Inject};

#[async_trait]
trait CacheStore: Send + Sync {
    async fn get(&self, key: &str) -> Option<String>;
}

struct MemoryCache(HashMap<String, String>);

#[async_trait]
impl CacheStore for MemoryCache {
    async fn get(&self, key: &str) -> Option<String> {
        self.0.get(key).cloned()
    }
}

async fn greeting(cache: Inject<dyn CacheStore>) -> String {
    cache.get("greeting").await.unwrap_or_default()
}

let app = Application::configure()
    .replace_env(Env::default())
    .with_services(|app| {
        app.singleton_as(async |_| {
            let cache = MemoryCache(HashMap::from([
                ("greeting".to_owned(), "Hello from the cache".to_owned()),
            ]));
            Ok(Arc::new(cache) as Arc<dyn CacheStore>)
        });
    })
    .with_routing(|routing, _| {
        routing.routes(|route| { route.get("/greeting", greeting); });
    })
    .create();
```

Without the dependency, write the boxed future that `async_trait` generates yourself:

```rust
use std::{future::Future, pin::Pin};

trait CacheStore: Send + Sync {
    fn get<'a>(&'a self, key: &'a str)
        -> Pin<Box<dyn Future<Output = Option<String>> + Send + 'a>>;
}
```

Either way, handlers call `cache.get("greeting").await` as usual.

<a name="choosing-an-implementation"></a>
### Choosing an implementation

The configuration is final when providers register services, so a provider can decide which services to register:

```rust
fn register(&self, app: &mut Registrar) {
    if app.config().section::<TelescopeConfig>().enabled {
        app.instance(Telescope::new());
    }
}
```

To choose between implementations of the same service, choose inside the factory. An enum works well when you know every implementation in advance. When other code should be able to add its own implementation, use a [trait contract](#trait-contracts):

```rust
pub enum Cache {
    Redis(RedisStore),
    File(FileStore),
}

app.singleton(async |app| {
    Ok(match app.config().section::<CacheConfig>().driver {
        CacheDriver::Redis => Cache::Redis(RedisStore::connect().await?),
        CacheDriver::File => Cache::File(FileStore::new(app.config().app.storage_path("cache"))),
    })
});
```

<a name="wiring-services-together"></a>
## Configuring and booting services

Configure a service completely in its factory, before returning it. The factory sees the final configuration, with every provider's defaults and your application's overrides:

```rust
app.singleton(async |app| {
    let config = app.config().section::<SearchConfig>();
    let mut search = Search::new();
    search.set_host(&config.host);

    Ok(search)
});
```

When the application boots, each provider's async `boot` method receives a `&Container`. Then your application's `booted` callbacks run and receive the `Container` itself. Use these hooks to validate services and initialize integrations through their public APIs, not to change their fields:

```rust
Application::configure()
    .booted(async |app| {
        app.resolve::<Search>().await?.validate()?;

        Ok(())
    })
```

A `booted` callback's future returns nothing, or a `laravel::Result` when it can fail. An error stops the application from booting. The container's `resolve` returns a `laravel::Result<Arc<T>>`, which is an error when the service isn't registered or fails to build. Register event listeners through [`with_events`](events.md#registering-listeners), not in these hooks.

<a name="using-services"></a>
## Using services

<a name="in-handlers"></a>
### In handlers

Handlers take an `Inject<T>` argument, which dereferences to the service:

```rust
async fn index(users: Inject<UserRepository>) -> Json<Vec<User>> {
    Json(users.all().await)
}
```

<a name="anywhere-else"></a>
### Anywhere else

Code without handler arguments, such as [middleware](middleware.md) or the closures given to [`once`](context.md#memoizing-with-once), can use `laravel::resolve`. Resolving may build the service, so `.await` it. It returns a `laravel::Result`:

```rust
pub async fn current_plan() -> laravel::Result<Option<Plan>> {
    Ok(laravel::resolve::<Billing>().await?.current_plan().await)
}
```

`laravel::resolve` gives you an `Inject<T>`, which you can keep as long as you need. A [middleware function](middleware.md#middleware-arguments) can take the service as an argument, and a middleware struct can resolve it:

```rust
impl Middleware for SignResponses {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        let signer = laravel::resolve::<Signer>().await?;

        let mut response = next.run(request).await;
        signer.sign(&mut response);

        Ok(response)
    }
}
```

`laravel::resolve` works anywhere the application is running: during a request, in boot hooks, inside [`Application::scope`](context.md#working-outside-a-request), and in factories and the tasks they spawn.

<a name="outside-the-application"></a>
### Outside the application

[Application tests](testing.md#unit-and-application-tests) with an `Application` argument run in a scope, so they resolve services as your handlers would and get the same instances:

```rust
#[laravel::test]
async fn the_index_lists_posts(app: laravel::Application) -> laravel::Result<()> {
    laravel::resolve::<Posts>().await?.create("Hello").await;

    app.get("/").await.assert_see("Hello");
    Ok(())
}
```

Code that created an application itself can call `app.resolve::<Posts>().await`. `Application::resolve` boots the application if needed. It panics if the application can't boot, or if the service isn't registered or fails to build. If the service's methods use helpers such as `laravel::url::route`, `laravel::once`, or cache stores, call them inside [`app.scope(..)`](context.md#working-outside-a-request), because they need the application's context.

<a name="services-are-shared"></a>
## Services are shared

Every request shares a singleton, on many threads at once. `Arc<T>` and `Inject<T>` let you read a service, but not change its fields, so a service whose state changes has to handle concurrent changes itself. Pass the current user, tenant, and other per-request state into a service's methods. Don't store it as "current" fields on a shared service.

<a name="changing-a-services-state"></a>
### Changing a service's state

Give the service fields that you can change through a shared reference. Use an atomic for a number, and put anything else behind a `Mutex`:

```rust
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

pub struct Visits {
    count: AtomicU64,
    recent: Mutex<Vec<String>>,
}

impl Visits {
    pub fn record(&self, path: &str) {
        self.count.fetch_add(1, Ordering::Relaxed);
        self.recent.lock().unwrap().push(path.to_owned());
    }
}
```

`record` takes `&self`, not `&mut self`, so any request can call it. Database pools and HTTP clients already handle concurrent use. For settings that never change during requests, [configure the service in its factory](#wiring-services-together).

<a name="locks-and-await"></a>
### Locks and `.await`

Release a `Mutex` lock before you `.await`. A handler that holds the standard library's lock across an `.await` doesn't compile, and the error points at the handler itself: Axum's `Handler` trait "is not satisfied". If you see that error, look for a lock held across an `.await`, and keep the lock in a block of its own:

```rust
pub async fn track(visits: Inject<Visits>, request: Request) -> laravel::Result<View> {
    {
        let mut recent = visits.recent.lock().unwrap();
        recent.push(request.path().to_owned());
    } // The lock is released here, before anything is awaited.

    let report = build_report().await?;
    // ...
}
```

If you need to `.await` while holding the lock, use an async lock such as `tokio::sync::Mutex` instead.

<a name="swapping-services-in-tests"></a>
## Swapping services in tests

Swapping in a fake for a test takes one line. `swap` registers the fake in place of the application's service and returns its shared handle for your assertions:

```rust
#[laravel::test]
async fn checkout_charges_the_customer(app: Application) {
    let stripe = app.swap(Stripe::fake());

    app.post("/checkout").await.assert_redirect();

    stripe.assert_charged(2_000);
}
```

For a [trait contract](#trait-contracts), keep a handle to the fake and swap it in with `swap_as`:

```rust
let billing = Arc::new(FakeBilling::default());
app.swap_as(Arc::clone(&billing) as Arc<dyn Billing>);

app.post("/checkout").await.assert_redirect();
billing.assert_charged(2_000);
```

Everything that resolves the service from then on receives the fake. Services already built with the original keep it, so swap a service before the requests that use it. The real service's factory never runs unless something resolved it first.

<a name="when-something-goes-wrong"></a>
## When something goes wrong

Resolving a service fails with a message that names the problem in these cases:

- **A service is missing.** "there's no `Database` service, which `Orders` needs: register it with a `#[singleton]` function, `app.singleton(..)` or `app.instance(..)`".
- **Services depend on each other in a cycle.** "`A` depends on itself: A → B → A".
- **A factory fails or panics.** The message names the service and the provider that registered it, or your application. A panic's message also says where the panic happened.

The failure reaches whatever resolved the service. For an `Inject<T>` argument, the request responds with a server error, and Laravel Omega [reports](errors.md#reporting-errors) the error. `laravel::resolve` returns the error, and a boot hook that resolves the service with `?` stops the application from booting. The error keeps the original error's type, [status](errors.md#errors-with-their-own-status), headers, causes, and source location, so typed reporters still receive it and a factory that fails with a `503` responds with a `503`. Everything waiting on a failed build receives its error, and the next resolution tries again.

If a provider's `boot` method or your application's `booted` callback fails, the application doesn't boot, and the error names the provider or your application.
