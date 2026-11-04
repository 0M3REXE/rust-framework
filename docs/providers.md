# Service providers

- [Introduction](#introduction)
- [Writing service providers](#writing-service-providers)
    - [The config method](#the-config-method)
    - [The register method](#the-register-method)
    - [The boot method](#the-boot-method)
- [Registering providers](#registering-providers)
- [Your application doesn't need one](#your-application-doesnt-need-one)

<a name="introduction"></a>
## Introduction

Service providers are how packages plug into a Laravel Rust application. With one provider, a package can add configuration, services, routes, middleware, views, listeners, console commands, and more, and your application picks it all up with a single line in `src/app.rs`.

If you're building an application, you don't need a provider of your own. `src/app.rs` has a builder callback for everything a provider can do. You'll write providers when you build a [package](packages.md), or when you'd like to group one area of a large application, such as billing, in one place.

<a name="writing-service-providers"></a>
## Writing service providers

A service provider is a type that implements the `ServiceProvider` trait. Every method has a default, so implement only the ones you need. This provider, from a billing package, reads the package's config section, registers its services and listeners, and adds a webhook route:

```rust
use laravel::config::{Config, Env, Section};
use laravel::container::Registrar;
use laravel::foundation::ServiceProvider;
use laravel::prelude::*;

#[derive(Clone, Section)]
pub struct BillingConfig {
    #[env("STRIPE_KEY", required)]
    pub key: String,

    #[env("STRIPE_WEBHOOKS", default = true)]
    pub webhooks: bool,
}

pub struct BillingServiceProvider;

impl ServiceProvider for BillingServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        app.discover(env!("CARGO_CRATE_NAME"));

        if app.config().section::<BillingConfig>().webhooks {
            app.routing().api(|route| {
                route.post("/stripe/webhook", webhook);
            });
        }
    }
}

async fn webhook() -> StatusCode {
    StatusCode::OK
}
```

<a name="the-config-method"></a>
### The config method

The `config` method sets the provider's config sections, usually from the environment. A package that [derives its sections](configuration.md#your-own-config-sections) sets them all with `config.discover(env!("CARGO_CRATE_NAME"), env)`, as above. Your application's config files run after every provider's `config`, so they can change anything a provider sets.

<a name="the-register-method"></a>
### The register method

The `register` method declares the package's [services](container.md) and adds its routes, middleware, views, and other definitions. The configuration is already final, so you can read `app.config()` to decide what to register, as the webhook route above does.

`app.discover(env!("CARGO_CRATE_NAME"))` registers the package's [service functions](container.md#service-functions), derived services, `#[listener]` functions, commands, and schedule, just as Laravel Rust does for your application. You may also register services one at a time with `instance` and `singleton`.

You can't resolve services in `register`, because nothing is built yet. Laravel Rust builds each service the first time something uses it.

<a name="the-commands-method"></a>
#### Routes, commands, and the rest

The `Registrar` has a builder for each part of the application. Each one works like the matching callback in `src/app.rs`, and its guide shows how to use it:

| Builder | Registers |
| --- | --- |
| `routing()` | [Routes](routing.md), in the `web` or `api` group, or neither with `routes`, and embedded [assets](packages.md) |
| `middleware()` | Global [middleware](middleware.md), or middleware for the `web` and `api` groups |
| `views()` | [View](views.md) namespaces, engines, and shared data |
| `events()` | [Event listeners](events.md) |
| `commands()` | [Console commands](console.md#writing-commands) |
| `schedule()` | [Scheduled tasks](scheduling.md) |
| `ticks()` | [Ticks](tasks.md#ticks), which repeat while the server runs |
| `exceptions()` | How the package's errors are [reported and rendered](errors.md#customizing-the-error-handler) |
| `logging()` | [`tracing` layers](logging.md#sending-logs-elsewhere), such as one for an error tracker |
| `head()` | Tags for the page's [`<head>`](head.md) |
| `sessions()`, `cache()`, `mail()`, `queue()`, `features()` | Drivers, such as a [session store](session.md#session-stores-of-your-own) or a [cache store](cache.md#custom-drivers) |
| `migrations()` | The package's [migrations](migrations.md) |

For example, a billing package may define a command, schedule it to run every morning, and embed its views. `discover` registers the command, so `register` only schedules it:

```rust
use laravel::console::command;

/// Sync the latest invoices from Stripe.
#[command("billing:sync-invoices")]
pub async fn sync_invoices() -> laravel::Result<()> {
    // Fetch the invoices...

    Ok(())
}

fn register(&self, app: &mut Registrar) {
    app.discover(env!("CARGO_CRATE_NAME"));

    app.schedule().command("billing:sync-invoices").daily_at("08:00");
    app.views().namespace("billing", laravel::embed!("resources/views"));
}
```

Embed a package's views and assets with `laravel::embed!`, so a deployed application doesn't need the package's source files.

<a name="the-boot-method"></a>
### The boot method

The async `boot` method runs once when the application boots, after every provider has registered. It receives the `Container`, so it may resolve services to check them. Use it only for checks that should keep the application from starting, since an error from `boot` stops the application from booting:

```rust
use laravel::container::Container;

async fn boot(&self, app: &Container) -> laravel::Result<()> {
    let config = app.config().section::<BillingConfig>();

    if !config.key.starts_with("sk_") {
        laravel::abort!(500, "STRIPE_KEY must be a secret key, which starts with `sk_`");
    }

    Ok(())
}
```

Configure a service in its factory, not in `boot`. Register routes, views, and other definitions in `register`, so Laravel Rust can check them when it creates the application.

<a name="registering-providers"></a>
## Registering providers

Register providers in `src/app.rs` with `with_providers`:

```rust
use laravel::Application;

Application::configure()
    .with_providers(|providers| {
        providers.add(laravel_rust_package::InspireServiceProvider);
        providers.add(billing::BillingServiceProvider);
    })
```

Providers run in the order you add them, so add packages first and your own providers after them. Your application's callbacks in `src/app.rs` always run after every provider, wherever `with_providers` appears in the builder, so your application can change or replace anything a package registers.

<a name="your-application-doesnt-need-one"></a>
## Your application doesn't need one

Laravel Rust applications don't need an `AppServiceProvider`, because the application builder in `src/app.rs` can do anything a provider can:

| Provider | In `src/app.rs` |
| --- | --- |
| `config` | `with_config` |
| `register` | `with_services` |
| `boot` | `booted` |
| `app.routing()` | `with_routing` |
| `app.middleware()` | `with_middleware` |
| `app.views()` | `with_views` |
| `app.events()` | `with_events` |
| `app.commands()` | `with_commands` |
| `app.schedule()` | `with_schedule` |
| `app.ticks()` | `with_ticks` |
| `app.exceptions()` | `with_exceptions` |
| `app.logging()` | `with_logging` |
| `app.head()` | `with_head` |
| `app.sessions()`, `app.cache()`, `app.mail()`, `app.queue()`, `app.features()` | `with_sessions`, `with_cache`, `with_mail`, `with_queue`, `with_features` |
| `app.migrations()` | `with_migrations` |

Only your application registers [authentication guards](authentication.md#registering-a-guard), with `with_auth`.

When `src/app.rs` grows large, you may move one area of your application into a provider of its own, such as a `BillingServiceProvider` in `src/billing.rs`. Use the matching `Registrar` builders in its `register`, read `app.config()` in place of the callbacks' config argument, and add the provider with `with_providers`.

The [example package](../../rust-package/README.md) has a complete provider with configuration, services, routes, middleware, embedded views, and tests. See [Package development](packages.md) for more on building packages.
