# Configuration

- [Introduction](#introduction)
- [Environment configuration](#environment-configuration)
    - [Reading environment variables](#reading-environment-variables)
    - [Required variables](#required-variables)
    - [Determining the current environment](#determining-the-current-environment)
- [Config files](#config-files)
- [Accessing configuration values](#accessing-configuration-values)
- [Your own config sections](#your-own-config-sections)
- [The built-in sections](#the-built-in-sections)
- [Debug mode](#debug-mode)
- [The base path](#the-base-path)
- [Configuration in tests](#configuration-in-tests)

<a name="introduction"></a>
## Introduction

Laravel Rust keeps all of its configuration in one typed value, `laravel::config::Config`. It has a section for each part of the framework, such as `app`, `session`, `cache`, and `database`, and room for sections of your own, such as your third-party credentials. Every setting is a field, so a typo in a setting's name doesn't compile.

Most settings come from environment variables. When you need more than a variable can say, such as a second database connection, you write a config file in `src/config/`. Config files are plain Rust functions, so they can use the same types and functions as the rest of your application.

<a name="environment-configuration"></a>
## Environment configuration

It's often helpful to have different settings depending on where your application runs. For example, you may use the memory cache on your machine and Redis in production.

Laravel Rust reads your process's environment variables, along with the `.env` file in the directory your application starts from. A fresh application includes a `.env.example` file with the most common variables, which you copy to `.env` when you set up the application. If you work with a team, keep `.env.example` up to date with placeholder values, so everyone can see which variables the application needs.

Variables already set in your environment, such as by your server, take precedence over `.env`.

> [!WARNING]
> Don't commit your `.env` file to source control. Each developer and server needs its own, and it holds secrets such as your encryption key.

In `.env`, a value can refer to another variable as `$NAME` or `${NAME}`. Put a value that contains a `$`, such as a password, in single quotes so it stays as written:

```ini
APP_NAME="My Application"
DATABASE_URL='postgres://app:s3cr$t@127.0.0.1/app'
```

<a name="reading-environment-variables"></a>
### Reading environment variables

Every config file receives the environment as a `laravel::config::Env`. Its `get` method parses a variable into the type you ask for, such as a number, a `bool`, or a `String`. It returns `None` when the variable is missing or empty, so you can follow it with a default:

```rust
let lifetime: u64 = env.get("SESSION_LIFETIME").unwrap_or(120);
let domain: Option<String> = env.get("SESSION_DOMAIN");
```

Booleans also accept `1` and `0`, `on` and `off`, and `yes` and `no`. A variable set to `null` counts as missing.

If a variable is set to a value that doesn't parse, such as `APP_DEBUG=maybe`, the application refuses to start and lists every invalid variable at once:

```text
the environment is invalid:
  - `APP_DEBUG` is set to `maybe`, which is invalid: provided string was not `true` or `false`
  - `SESSION_LIFETIME` is set to `forever`, which is invalid: invalid digit found in string
```

A typo in `.env` stops your application at startup, instead of quietly using the default.

<a name="required-variables"></a>
### Required variables

Read a variable your application can't run without, such as an API key, with `require` instead of `get`:

```rust
let stripe_key: String = env.require("STRIPE_KEY");
```

When the variable is missing or empty, the application refuses to start, and the startup error lists it with any invalid variables.

<a name="determining-the-current-environment"></a>
### Determining the current environment

The `APP_ENV` variable names the environment your application runs in. You may read it as an `Environment` from `config.app.env`:

```rust
use laravel::config::app::Environment;

let env = &laravel::config().app.env;

if env.is_local() {
    // The environment is local...
}

if matches!(env, Environment::Local | Environment::Staging) {
    // The environment is either local or staging...
}
```

`Environment` has `Local`, `Testing`, `Staging`, and `Production` variants, and `Production` is the default. Any other name becomes `Environment::Other(name)`.

<a name="config-files"></a>
## Config files

Each built-in section reads its environment variables over its defaults. To change a setting in code, write a config file: a function in `src/config/` marked `#[config::section]` that takes the environment and returns the section.

For example, this config file stores sessions in files instead of cookies, unless `SESSION_DRIVER` says otherwise:

```rust
// src/config/session.rs
use laravel::config::session::{Driver, Session};
use laravel::config::{self, Env};

#[config::section]
fn session(env: &Env) -> Session {
    Session {
        driver: env.get("SESSION_DRIVER").unwrap_or(Driver::File),
        ..Session::from_env(env)
    }
}
```

The `..Session::from_env(env)` at the end fills in every other field from the environment and its defaults. Declare the file as a module in `src/config/mod.rs`, next to the skeleton's config files:

```rust
// src/config/mod.rs
mod session;
```

That's all. Laravel Rust finds every `#[config::section]` function in your application, so there's nothing to register. Config files run after [service providers](providers.md) set their defaults, so your values win.

You may also change configuration in `src/app.rs` with `with_config`. Its callbacks run after your config files, which makes it a good fit for small changes:

```rust
use laravel::Application;
use laravel::time::ToSpan;

Application::configure()
    .with_config(|config, _env| {
        config.session.lifetime = 5.minutes().into();
    })
```

<a name="accessing-configuration-values"></a>
## Accessing configuration values

`laravel::config()` returns the configuration anywhere in your application, such as in a handler, middleware, or a console command. Each setting is a field:

```rust
use laravel::prelude::*;

pub async fn show() -> String {
    let config = laravel::config();

    format!("Welcome to {}", config.app.name)
}
```

[Service providers](providers.md) run before the application is ready, so they read configuration through `app.config()` instead.

<a name="your-own-config-sections"></a>
## Your own config sections

Your application may have config sections of its own, such as the credentials for the services it calls. A section is a struct that derives `Section`. Each field names the environment variable it reads. The skeleton keeps these sections in `src/config/services.rs`:

```rust
// src/config/services.rs
use laravel::config::Section;
use laravel::time::ExactDuration;

#[derive(Clone, Section)]
pub struct Stripe {
    /// Stripe's secret key.
    #[env("STRIPE_KEY", required)]
    pub key: String,

    /// The account to send payouts to, if any.
    #[env("STRIPE_ACCOUNT")]
    pub account: Option<String>,

    /// How long to wait for Stripe before giving up.
    #[env("STRIPE_TIMEOUT", seconds, default = 10)]
    pub timeout: ExactDuration,
}
```

Laravel Rust finds the sections in your application and reads them from the environment when it starts, so there's nothing to register. `STRIPE_KEY` is [required](#required-variables), so the application won't start without it. A field whose variable isn't set takes its `default`, or its type's default.

Each field's `#[env(..)]` takes the variable's name, followed by any of these options:

| Option | Reads |
| --- | --- |
| `required` | A variable the application can't start without |
| `default = ..` | The field's default, such as `8000` or `"us-east-1"` |
| `seconds`, `minutes` | A whole number, as an [`ExactDuration`](time.md#lengths-of-time) |
| `separator = ","` | A list of strings, such as `admin,editor` |

The derive writes the section's `Default` for you, so don't derive or implement `Default` yourself. The `Section` derive's Rustdoc lists the rest of the options.

To use a section in a handler, accept it as a `Section` argument:

```rust
use laravel::config::Section;
use laravel::http::client;
use laravel::prelude::*;

use crate::config::services::Stripe;

pub async fn store(stripe: Section<Stripe>) -> laravel::Result<Redirect> {
    client::post("https://api.stripe.com/v1/payment_intents")
        .token(&stripe.key)
        .form([("amount", "2000"), ("currency", "usd")])
        .await?;

    Ok(Redirect::back())
}
```

Elsewhere, read it from the configuration with `section`:

```rust
let key = &laravel::config().section::<Stripe>().key;
```

To change one setting in a section, such as a package's, use `section_mut` in a `with_config` callback:

```rust
use laravel::Application;
use laravel_rust_package::InspireConfig;

Application::configure()
    .with_config(|config, _env| {
        config.section_mut::<InspireConfig>().header = false;
    })
```

<a name="the-built-in-sections"></a>
## The built-in sections

`config.app` reads these variables:

| Field | Variable | Default |
| --- | --- | --- |
| `name` | `APP_NAME` | `Laravel` |
| `env` | `APP_ENV` | `production` |
| `debug` | `APP_DEBUG` | `false` |
| `url` | `APP_URL` | `http://localhost` |
| `key` | `APP_KEY` | none. Run `cargo run -- key:generate` |
| `previous_keys` | `APP_PREVIOUS_KEYS`, comma-separated | none |
| `base_path` | `APP_BASE_PATH` | `.`, the working directory |

`config.server` reads these variables, which [serving your application](console.md#serving-your-application) explains:

| Field | Variable | Default |
| --- | --- | --- |
| `host` | `SERVER_HOST` | `127.0.0.1` |
| `port` | `SERVER_PORT` | `8000` |
| `shutdown_timeout` | `SERVER_SHUTDOWN_TIMEOUT`, in seconds | 20 seconds |

`config.session` reads these variables:

| Field | Variable | Default |
| --- | --- | --- |
| `driver` | `SESSION_DRIVER` | `cookie` |
| `lifetime` | `SESSION_LIFETIME`, in minutes | 120 minutes |
| `expire_on_close` | `SESSION_EXPIRE_ON_CLOSE` | `false` |
| `encrypt` | `SESSION_ENCRYPT` | `false` |
| `cookie` | `SESSION_COOKIE` | the app's name, as `my_app_session` |
| `domain` | `SESSION_DOMAIN` | none |
| `secure` | `SESSION_SECURE_COOKIE` | when `APP_URL` is `https` |
| `same_site` | `SESSION_SAME_SITE` | `lax` |

The guide for each of the other sections covers its settings: [cache](cache.md#configuration), [database](database.md#configuration), [hashing](hashing.md#configuration), [logging](logging.md#configuration), [queues](queues.md#configuration), [Redis](redis.md#configuration), [tracing](tracing.md#exporting-traces), and [CORS](routing.md#cors).

<a name="debug-mode"></a>
## Debug mode

`APP_DEBUG` controls how much the user sees when something goes wrong. With debug mode on, server errors render a detailed page with the error, its causes, the route, and the request. Debug mode also reads [the root view](inertia.md#the-root-view) and your Vite manifest on each request, so your edits show up without a restart. Turn it on while you develop.

> [!WARNING]
> Always set `APP_DEBUG` to `false` in production. Debug pages can show your users sensitive details about your application.

<a name="the-base-path"></a>
## The base path

Laravel Rust finds your `public`, `storage`, and `resources` directories in your application's base path. By default, the base path is the directory your application starts from. If a process manager starts your application from somewhere else, set `APP_BASE_PATH` in its environment:

```ini
APP_BASE_PATH=/srv/my-app
```

> [!NOTE]
> Laravel Rust always reads `.env` from the directory your application starts from, so setting `APP_BASE_PATH` in `.env` doesn't move it. Set `APP_BASE_PATH` in the process manager instead, or start the application from its root, such as with systemd's `WorkingDirectory=` or a container's `WORKDIR`.

Relative paths you give the framework, such as a [`File`](responses.md#files) response's, resolve against the base path. To build paths of your own, use the `app` section's helpers:

```rust
let app = &laravel::config().app;

let invoice = app.storage_path("app/invoices/1234.pdf");
let logo = app.public_path("images/logo.svg");
```

<a name="configuration-in-tests"></a>
## Configuration in tests

Tests run at the same time and share the process's environment, so give each test application an environment of its own instead of changing the process's. The skeleton's `src/testing.rs` calls `for_testing`, which gives the application a fixed environment, with a fresh key and with sessions and the cache in memory. An application configured this way ignores your `.env` file.

To set a variable for one test, write a factory in your test file that calls `with_env`, then name it in the test's attribute:

```rust
use laravel::testing::prelude::*;

fn short_sessions() -> Application {
    app::testing::configure().with_env("SESSION_LIFETIME", "5").create()
}

#[laravel::test(app = short_sessions)]
async fn sessions_expire_after_five_minutes(app: Application) {
    assert_eq!(app.config().session.lifetime, 5.minutes());
}
```

[Testing](testing.md#configuring-your-tests) lists the variables `for_testing` sets.
