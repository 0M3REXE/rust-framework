# Package development

- [Introduction](#introduction)
- [Creating a package](#creating-a-package)
- [Service providers](#service-providers)
- [Installing a package](#installing-a-package)
    - [Adding the crate](#adding-the-crate)
    - [Enabling package features](#enabling-package-features)
    - [Registering the provider](#registering-the-provider)
- [Configuration](#configuration)
- [Services](#services)
- [Commands](#commands)
- [Routes](#routes)
- [Middleware](#middleware)
- [Views](#views)
- [Head metadata](#head-metadata)
- [Assets](#assets)
    - [Building assets with Vite](#building-assets-with-vite)
- [Logging](#logging)
- [Errors](#errors)
- [Checks at boot](#checks-at-boot)
- [Testing packages](#testing-packages)

<a name="introduction"></a>
## Introduction

Packages are the main way to add features to Laravel Rust. A package might be a client for a payment provider or a complete admin panel. Either way, it's an ordinary Rust crate that depends on `laravel` and plugs into an application through a [service provider](providers.md). Once you've written one, any application can install it by adding the crate and registering your provider.

This page builds on `laravel-rust-package`, a small package of inspiring quotes that adds configuration, a service, routes, middleware, a view, and a stylesheet.

<a name="creating-a-package"></a>
## Creating a package

A package is a library crate that depends on `laravel`. Turn off Laravel Rust's default features, and enable only the ones your package uses:

```toml
[dependencies]
laravel-rust = { path = "../rust-framework", default-features = false }
```

For now, packages depend on the framework by path. Cargo combines every crate's features, so a package that keeps the defaults turns on Inertia and MiniJinja in every application that installs it. Enable `inertia` only if your package uses `laravel::inertia`, and `minijinja` only if it uses the MiniJinja engine directly.

<a name="service-providers"></a>
## Service providers

Everything your package adds to an application goes through its service provider:

```rust
use laravel::config::{Config, Env};
use laravel::container::{Container, Registrar};
use laravel::foundation::ServiceProvider;

pub struct InspireServiceProvider;

impl ServiceProvider for InspireServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        // Set your package's configuration...
    }

    fn register(&self, app: &mut Registrar) {
        // Register services, commands, routes, views, and more...
    }

    async fn boot(&self, app: &Container) -> laravel::Result<()> {
        // Check that the package can run...

        Ok(())
    }
}
```

Each method is optional. Most of what a package adds goes in `register`, through builders such as `app.routing()` and `app.views()`. The sections below show the builders one at a time, but your provider calls them all from one `register` method. [Service providers](providers.md) covers each builder and the order everything runs in.

<a name="installing-a-package"></a>
## Installing a package

Installing a package takes two steps: add the crate to your application, then register its service provider.

<a name="adding-the-crate"></a>
### Adding the crate

For now, Laravel Rust's crates depend on each other through sibling paths, as [Installation](installation.md#creating-an-application) describes. From your application's directory, add the package with `cargo add --path`:

```shell
cargo add --path ../rust-package
```

Cargo adds the package to the `[dependencies]` section of your `Cargo.toml`:

```toml
[dependencies]
laravel-rust-package = { version = "0.1.0", path = "../rust-package" }
```

<a name="enabling-package-features"></a>
### Enabling package features

Some packages put optional parts behind Cargo features, so applications that don't use them don't compile them. For example, a billing package might keep its invoice PDFs behind a `pdf` feature. The package's README lists its features. Turn on the ones you need with `--features`:

```shell
cargo add --path ../acme-billing --features pdf
```

To change the features later, edit the dependency in `Cargo.toml`:

```toml
acme-billing = { version = "0.3.0", path = "../acme-billing", features = ["pdf"] }
```

You don't need to turn on Laravel Rust features for a package. The package turns on the framework features it uses, and Cargo combines them with your application's.

<a name="registering-the-provider"></a>
### Registering the provider

Register the package's provider in `src/app.rs` with `with_providers`:

```rust
use laravel::Application;

Application::configure()
    .with_providers(|providers| {
        providers.add(laravel_rust_package::InspireServiceProvider);
    })
```

Your application's own callbacks, such as `with_config` and `with_middleware`, run after every provider, so the application can change anything a package sets up.

<a name="configuration"></a>
## Configuration

A package's configuration is a [config section](configuration.md#your-own-config-sections) of its own, derived the same way an application derives one:

```rust
use laravel::config::Section;

#[derive(Debug, Clone, Section)]
pub struct InspireConfig {
    #[env("INSPIRE_HEADER", default = true)]
    pub header: bool,
    #[env("INSPIRE_QUOTES", separator = "|")]
    pub quotes: Vec<String>,
}
```

The provider sets your crate's sections in its `config` method:

```rust
fn config(&self, config: &mut Config, env: &Env) {
    config.discover(env!("CARGO_CRATE_NAME"), env);
}
```

The application's configuration runs afterwards, so it may change one of your settings and keep the rest of your defaults:

```rust
Application::configure()
    .with_config(|config, _| {
        config.section_mut::<InspireConfig>().header = false;
    })
```

`section_mut` needs your section to implement `Clone`.

<a name="services"></a>
## Services

Register your package's services in `register`. Say the package has a `Quotes` service, which holds the quotes to choose from:

```rust
use laravel::container::Registrar;

#[derive(Clone)]
pub struct Quotes {
    quotes: Vec<String>,
}

impl Quotes {
    pub fn new(quotes: Vec<String>) -> Self {
        Self { quotes }
    }

    pub fn all(&self) -> &[String] {
        &self.quotes
    }
}

fn register(&self, app: &mut Registrar) {
    app.singleton(async |app| {
        let config = app.config().section::<InspireConfig>();

        Ok(Quotes::new(config.quotes.clone()))
    });
}
```

A singleton's factory runs the first time something resolves the service, so it sees the final configuration, including the application's changes.

You may also write the factory as a [service function](container.md#service-functions). Register your package's service functions, command functions, and tagged listeners all at once with `discover`:

```rust
use laravel::config::Section;
use laravel::container::singleton;

#[singleton]
async fn quotes(config: Section<InspireConfig>) -> laravel::Result<Quotes> {
    Ok(Quotes::new(config.quotes.clone()))
}

fn register(&self, app: &mut Registrar) {
    app.discover(env!("CARGO_CRATE_NAME"));
}
```

Applications may then take your service as an `Inject<Quotes>` argument, or replace it with their own. See [Service container](container.md) for more.

<a name="commands"></a>
## Commands

A package's [console commands](console.md#writing-commands) take services the same way an application's do:

```rust
use laravel::console::{Console, command};
use laravel::container::Inject;

/// List every inspiring quote.
#[command("inspire:list")]
pub async fn list_quotes(console: &mut Console, quotes: Inject<Quotes>) {
    for quote in quotes.all() {
        console.line(quote);
    }
}
```

`app.discover(env!("CARGO_CRATE_NAME"))` registers your command functions, as the [Services](#services) section shows. Register a [command struct](console.md#command-structs) with `app.commands().add::<ListQuotes>()`. An application may replace one of your commands by registering its own command with the same name.

<a name="routes"></a>
## Routes

Add routes to the `web` or `api` group through `app.routing()`:

```rust
use laravel::container::{Inject, Registrar};

fn register(&self, app: &mut Registrar) {
    app.routing().web(|route| {
        route.get("/inspire", inspire);
    });
}

/// `GET /inspire`: every quote, one per line.
pub async fn inspire(quotes: Inject<Quotes>) -> String {
    quotes.all().join("\n")
}
```

Make your handlers public. [Routes are identified by their handlers](routing.md#routes-are-identified-by-their-handlers), so applications link to your routes through them, as in `laravel::url::route(laravel_rust_package::inspire, ())`.

<a name="middleware"></a>
## Middleware

Add [middleware](middleware.md) through `app.middleware()`. Configuration is already final in `register`, so you may add only the middleware that's turned on, instead of checking on every request:

```rust
use laravel::container::Registrar;

fn register(&self, app: &mut Registrar) {
    if app.config().section::<InspireConfig>().header {
        app.middleware().web(|web| {
            web.append(AddInspiration);
        });
    }
}
```

Here, `AddInspiration` is the package's middleware, which adds a quote to each response's headers. The application's `with_middleware` runs afterwards, so it can remove yours with `web.remove::<AddInspiration>()`.

<a name="views"></a>
## Views

A package embeds its files in the binary with `laravel::embed!`, which takes a directory relative to your package's `Cargo.toml`. To ship [views](views.md), embed them and register them under a namespace through `app.views()`:

```rust
use laravel::container::Registrar;

fn register(&self, app: &mut Registrar) {
    app.views().namespace("inspire", laravel::embed!("resources/views"));
}
```

Your views then take the namespace in their names, as in `view("inspire::quote", data! { quote })`. An application may override one by placing its own file in `resources/views/vendor/inspire`.

The application's engine renders your `.html` views, so your package doesn't need the `minijinja` feature. Your tests do, so enable it in your dev-dependencies:

```toml
[dev-dependencies]
laravel-rust = { path = "../rust-framework", default-features = false, features = ["minijinja"] }
```

In debug mode, Laravel Rust reads views from your package's directory instead of the binary, so your edits show up without a rebuild. A new file needs a rebuild.

<a name="head-metadata"></a>
## Head metadata

To give every page tags of your own, such as a theme color, merge them into the [head metadata](head.md) defaults through `app.head()`:

```rust
use laravel::container::Registrar;
use laravel::head::Head;

fn register(&self, app: &mut Registrar) {
    app.head().defaults(Head::new().theme_color("#ffffff"));
}
```

The application's `with_head` runs after every package, so its settings win.

<a name="assets"></a>
## Assets

A package embeds its stylesheets, scripts, and images the same way, and Laravel Rust serves them at `/vendor/<namespace>/<path>`. Register them through `app.routing()`:

```rust
use laravel::container::Registrar;

fn register(&self, app: &mut Registrar) {
    app.routing().assets("inspire", laravel::embed!("public"));
}
```

Link to an asset with `vendor_asset`, in Rust or in a view:

```html
<link rel="stylesheet" href="{{ vendor_asset("inspire", "inspire.css") }}">
```

The URL includes a hash of the file, as in `/vendor/inspire/inspire.css?id=34b6aba9…`, so browsers can cache it and still pick up changes. An application may replace one of your assets by placing its own file in `public/vendor/inspire`.

<a name="building-assets-with-vite"></a>
### Building assets with Vite

A package may build its JavaScript and CSS with its own Vite setup. Build them before you publish, include the built files in the crate, and embed them like any other assets. Applications that use your package don't need Node or Vite.

For a single JavaScript entry point, this Vite 8 configuration builds a predictable `dist/app.js`, and `dist/style.css` if the entry imports CSS:

```js
import { defineConfig } from 'vite';

export default defineConfig({
    base: '/vendor/dashboard/',
    publicDir: false,
    build: {
        outDir: 'dist',
        cssCodeSplit: false,
        rolldownOptions: {
            input: 'resources/js/app.js',
            output: {
                entryFileNames: 'app.js',
                assetFileNames: '[name][extname]',
                codeSplitting: false,
            },
        },
    },
});
```

Import your stylesheet from the entry point, such as `import '../css/app.css'`. `base` matches the URL your package serves its files from, so references to fonts and images resolve. Turning off code splitting also bundles dynamic imports, so use one entry point.

Images, fonts, and workers may still be separate files, so embed the whole build directory. Register it in your provider, then link to the known file names from your views:

```rust
fn register(&self, app: &mut Registrar) {
    app.routing().assets("dashboard", laravel::embed!("dist"));
}
```

```html
<link rel="stylesheet" href="{{ vendor_asset("dashboard", "style.css") }}">
<script type="module" src="{{ vendor_asset("dashboard", "app.js") }}"></script>
```

<a name="including-the-build-in-the-published-crate"></a>
#### Including the build in the published crate

`embed!` reads the built files when an application compiles your package, so your published crate must include them, even if Git ignores `dist`. List every file your crate needs in the `include` list of your `[package]` section:

```toml
[package]
include = ["src/**", "resources/views/**", "dist/**", "Cargo.toml", "README.md", "LICENSE"]
```

Cargo doesn't run Vite for you, so build your assets before each release, and check that the package lists them:

```shell
npx vite build
cargo package --list
```

<a name="logging"></a>
## Logging

A package may send the application's logs to a destination of its own, such as an error tracker, by adding a `tracing` layer through `app.logging()`. Add the layer only when it's turned on:

```rust
use laravel::container::Registrar;

fn register(&self, app: &mut Registrar) {
    if app.config().section::<TelemetryConfig>().enabled {
        app.logging().layer(telemetry_layer());
    }
}
```

Here, `TelemetryConfig` is the package's config section, and `telemetry_layer` builds its layer. The layer receives events alongside the application's log channels. See [Sending logs elsewhere](logging.md#sending-logs-elsewhere) for more.

<a name="errors"></a>
## Errors

Give your package's expected errors their status with [`#[derive(Status)]`](errors.md#errors-with-their-own-status), so applications don't have to register the type:

```rust
use laravel::exceptions::Status;

#[derive(Debug, thiserror::Error, Status)]
#[error("The card was declined.")]
#[status(402)]
pub struct CardDeclined;
```

A package configures the rest of its error handling through `app.exceptions()`, the same `Exceptions` builder that an application's `with_exceptions` receives. There, `status::<E>(..)` gives a status to an error type from another crate, and a [renderer](errors.md#rendering-errors) may render your errors. The application's `with_exceptions` runs afterwards and takes precedence.

<a name="checks-at-boot"></a>
## Checks at boot

A provider's `boot` method runs when the application boots, and returning an error stops the application from starting. Use it to catch a configuration mistake at deploy time, rather than on the first request. When its header is on, the quotes package refuses to start if a quote can't be sent in a header:

```rust
use laravel::container::Container;
use laravel::http::HeaderValue;

async fn boot(&self, app: &Container) -> laravel::Result<()> {
    if !app.config().section::<InspireConfig>().header {
        return Ok(());
    }

    let quotes = app.resolve::<Quotes>().await?;

    if let Some(quote) = quotes.all().iter().find(|quote| HeaderValue::from_str(quote).is_err()) {
        return Err(laravel::abort_with(500, format!("The quote `{quote}` can't be sent in a header.")));
    }

    Ok(())
}
```

The error message names your provider.

<a name="testing-packages"></a>
## Testing packages

A package's tests build a small application around the package, the same way a real application uses it:

```rust
use laravel::testing::prelude::*;
use laravel_rust_package::InspireServiceProvider;

fn app() -> Application {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_providers(|providers| {
            providers.add(InspireServiceProvider);
        })
        .create()
}

#[laravel::test(app = app)]
async fn the_package_route_responds_with_a_quote(app: Application) {
    app.get("/inspire").await.assert_ok();
}
```

`#[laravel::test(app = app)]` builds the application with your `app` function, boots it, and runs the test in its context. `for_testing` gives the application a fixed environment, an encryption key, and an in-memory session and cache. See [Testing](testing.md) for everything the test client can do.
