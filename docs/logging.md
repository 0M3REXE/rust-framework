# Logging

- [Introduction](#introduction)
- [Configuration](#configuration)
    - [Log levels](#log-levels)
    - [Formats](#formats)
    - [Channels](#channels)
    - [Channel levels and formats](#channel-levels-and-formats)
- [Writing log messages](#writing-log-messages)
    - [Structured fields](#structured-fields)
- [Request context](#request-context)
    - [Request IDs](#request-ids)
    - [Command context](#command-context)
    - [Adding context](#adding-context)
- [Errors and panics](#errors-and-panics)
- [Framework log lines](#framework-log-lines)
- [Sending logs elsewhere](#sending-logs-elsewhere)
    - [Sentry](#sentry)
    - [From packages](#from-packages)
- [Installing the logger yourself](#installing-the-logger-yourself)

<a name="introduction"></a>
## Introduction

Logs tell you what your application is doing, and what went wrong when a user reports a problem. Laravel Rust writes your logs to standard error, to daily files, or to both, as readable text or as JSON. It tags each line with the request or command it came from, so you can follow one request through your logs.

Logging is built on the [`tracing`](https://docs.rs/tracing) crate, so if you've used it before, you already know how to log. Every crate that logs with `tracing`, including your packages and your database driver, writes to the same place in the same format.

<a name="configuration"></a>
## Configuration

These environment variables configure logging:

| Variable | What it sets | Default |
| --- | --- | --- |
| `LOG_LEVEL`, or `RUST_LOG` | The [level](#log-levels) of messages to write | `info` |
| `LOG_FORMAT` | The [format](#formats): `text` or `json` | `text` |
| `LOG_CHANNEL` | The [channels](#channels) to write to, such as `stderr,daily` | `stderr` |
| `LOG_DAILY_LEVEL`, `LOG_STDERR_LEVEL`, `LOG_STDOUT_LEVEL` | A [channel's own level](#channel-levels-and-formats) | `LOG_LEVEL` |
| `LOG_DAILY_DAYS` | How many days of files the `daily` channel keeps, or `0` to keep them all | `14` |

<a name="log-levels"></a>
### Log levels

The level decides which messages Laravel Rust writes: `trace`, `debug`, `info`, `warn`, or `error`. Laravel Rust writes messages at the given level and above, so `info` writes `info`, `warn`, and `error` messages. To write nothing, use `off`.

You may also give each module its own level, with `tracing`'s filter syntax. This filter writes `debug` messages from your application, and only warnings from SQLx:

```ini
LOG_LEVEL=info,app=debug,sqlx=warn
```

`RUST_LOG` takes the same syntax, and wins over `LOG_LEVEL` when you set both. A level that Laravel Rust doesn't recognize, such as `LOG_LEVEL=verbose` or `LOG_LEVEL=info,verbose`, stops your application from starting, rather than silently hiding your logs.

<a name="formats"></a>
### Formats

The `text` format writes one readable line per message. The `json` format writes one JSON object per line, for a log aggregator to index:

```ini
LOG_FORMAT=json
```

<a name="channels"></a>
### Channels

Channels decide where Laravel Rust writes your logs:

| Channel | Where |
| --- | --- |
| `stderr` | Standard error, where process managers and containers collect logs. The default. |
| `stdout` | Standard output. |
| `daily` | A file per day in `storage/logs`, such as `laravel.2026-10-04.log`. |

To write to more than one channel, list them. A new application writes to both your terminal and a daily file:

```ini
LOG_CHANNEL=stderr,daily
```

<a name="channel-levels-and-formats"></a>
### Channel levels and formats

The level and format apply to every channel, unless a channel has its own. A new application keeps only warnings and errors in its files, while your terminal shows `info` and above:

```ini
LOG_LEVEL=info
LOG_DAILY_LEVEL=warn
```

To give a channel its own format, list your channels in a `src/config/logging.rs` [config file](configuration.md#config-files). This one writes the daily files as JSON:

```rust
// src/config/logging.rs
use laravel::config::logging::{LogChannel, LogFormat, Logging};
use laravel::config::{self, Env};

#[config::section]
fn logging(env: &Env) -> Logging {
    Logging {
        channels: vec![
            LogChannel::stderr(),
            LogChannel::daily().level("warn").format(LogFormat::Json),
        ],
        ..Logging::from_env(env)
    }
}
```

Then declare the file in `src/config/mod.rs` with `mod logging;`. A channel listed in code ignores its `LOG_<CHANNEL>_LEVEL` variable, so give it a level with `level`, as the daily channel above does.

<a name="writing-log-messages"></a>
## Writing log messages

You may write log messages anywhere in your application with `tracing`'s macros, one for each level:

```rust
tracing::trace!("Exploring the details");
tracing::debug!("Looking up the user");
tracing::info!("The order was placed");
tracing::warn!("The payment provider is slow");
tracing::error!("The payment failed");
```

<a name="structured-fields"></a>
### Structured fields

Instead of formatting values into the message, pass them as fields. Laravel Rust writes the fields after the message, and in the `json` format, your log aggregator can search them:

```rust
tracing::info!(order.id = order.id, total = order.total, "The order was placed");
```

To write a value with its `Display` or `Debug` implementation, prefix it with `%` or `?`:

```rust
tracing::warn!(%user.email, ?retries, "The welcome email bounced");
```

<a name="request-context"></a>
## Request context

Every request runs inside a `request` span, with the request's ID, method, path, and route. Each message written while Laravel Rust handles the request carries these fields, whether your code or a package writes it:

```text
INFO request{id=4bf92f3577b34da6a3ce929d0e0e4736 method=GET path=/users/1 route=/users/{user}}: app::users: Looking up the user
```

As each request finishes, Laravel Rust writes a line with its [status and duration](#framework-log-lines).

<a name="request-ids"></a>
### Request IDs

Each response includes its request's ID in the `X-Request-Id` header, so you may search your logs for the ID that a user reports. A request that arrives with an `X-Request-Id` header, such as from a load balancer, keeps that ID. To use the ID yourself, take a `RequestId` argument in your handler:

```rust
use laravel::http::RequestId;

pub async fn show(id: RequestId) -> String {
    format!("Your request was {id}")
}
```

<a name="command-context"></a>
### Command context

Every console command runs inside a `command` span, with the command's name:

```text
INFO command{command=reports:generate}: app::reports: Generating the monthly report
```

Long-running commands, such as `serve`, `schedule:work`, and `queue:work`, have no span of their own. Instead, each request, [scheduled task](scheduling.md), and [queued job](queues.md) they run has its own span.

<a name="adding-context"></a>
### Adding context

`laravel::context::add` attaches a value, such as the user's tenant, to every message written afterward while Laravel Rust handles the request. That includes any failure it reports. A [middleware](middleware.md) is a good place to add the value:

```rust
use laravel::http::{Next, middleware};
use laravel::prelude::*;

#[middleware]
pub async fn identify_tenant(request: Request, next: Next) -> Response {
    // `acme.example.com` is the `acme` tenant...
    let tenant = request.host().split('.').next().unwrap_or_default().to_owned();

    laravel::context::add("tenant", tenant);

    next.run(request).await
}
```

In the `text` format, the values follow the message's own fields. In the `json` format, they're the line's `context` object:

```text
INFO request{id=4bf92f… method=POST path=/orders route=/orders}: app::orders: Order placed order_id=1042 tenant="acme"
```

You may read the values back, too. For a value that only your own code needs, use `add_hidden`, which keeps the value out of the logs:

```rust
use laravel::context;

let tenant: Option<String> = context::get("tenant");

context::add_hidden("plan", "pro");

let plan: Option<String> = context::get_hidden("plan");
```

The values belong to the request, and are gone when it ends. A task that you spawn with `tokio::spawn` loses them, unless you run it in the request's context with [`Context::scope`](context.md).

<a name="errors-and-panics"></a>
## Errors and panics

The [error handler](errors.md) logs each failure at the `error` level, with its type, where it happened, the errors that caused it, and the request's context. When a handler panics, the line includes the file and line where it panicked:

```text
ERROR request{id=… method=GET path=/reports}: error reported error=No such file or directory (os error 2) type="core::io::error::Error" location=src/http/handlers/reports.rs:42:31 causes=[]
ERROR request{id=… method=GET path=/reports}: error reported error=panic at src/http/handlers/reports.rs:42:9: the disk is full type="laravel::exceptions::panic::Panic" causes=[]
```

<a name="framework-log-lines"></a>
## Framework log lines

Laravel Rust logs what it does under `laravel::` targets. Most of these lines are at the `debug` level, so they're hidden by default. To see them, raise a target's level. This filter shows every database query and cache operation:

```ini
LOG_LEVEL=info,laravel::cache=debug,sqlx::query=debug
```

| Target | Level | What it logs |
| --- | --- | --- |
| `laravel::request` | `info` | Each request as it finishes, with its `status` and `duration_ms` |
| `laravel::console` | `debug` | Each [console command](console.md) as it finishes, with its `exit_code` and `duration_ms` |
| `laravel::http::client` | `debug` | Each [outgoing request](http-client.md) as it finishes, with its `status` or `error`, and its `duration_ms` |
| `laravel::cache` | `debug` | Each key the [cache](cache.md#logging) reads, writes, or removes |
| `laravel::redis` | `debug` | Each [Redis](redis.md) command, without its arguments |
| `laravel::mail` | `debug` | Each email that a [mailer](mail.md#tracing-and-logging) sends |
| `laravel::view` | `debug` | Each [view](views.md) rendered, with its `duration_ms` |
| `sqlx::query` | `debug` | Each [database](database.md) statement. Statements slower than a second log at `warn` |

<a name="sending-logs-elsewhere"></a>
## Sending logs elsewhere

Anything that receives `tracing` events, such as an error tracker, can receive your logs as a `tracing` layer. Add layers alongside your channels with `with_logging` in `src/app.rs`:

```rust
Application::configure()
    .with_logging(|logging, _| {
        logging.layer(my_layer);
    })
```

A layer receives every message at every level, so use `with_filter` from the `tracing_subscriber` crate to choose the messages it gets. To export traces, see [Tracing](tracing.md).

<a name="sentry"></a>
### Sentry

For example, to send errors to [Sentry](https://sentry.io), add the `sentry` crate with its `tracing` feature, and the `tracing-subscriber` crate. Then, in `src/app.rs`, add Sentry's error layer and start Sentry in a boot hook:

```rust
// src/app.rs
use laravel::Application;
use sentry::integrations::tracing::ErrorLayer;
use tracing_subscriber::Layer;
use tracing_subscriber::filter::LevelFilter;

Application::configure()
    .with_logging(|logging, _| {
        logging.layer(ErrorLayer::new().with_filter(LevelFilter::ERROR));
    })
    .with_services(|app| {
        app.singleton(|_| async { Ok(sentry::init(sentry::ClientOptions::new())) });
    })
    .booted(|app| async move { app.resolve::<sentry::ClientInitGuard>().await.map(drop) })
```

Start Sentry in the boot hook, not in `main`. Your application loads `.env` into the process environment just before it boots, so `sentry::init` reads the `SENTRY_DSN` you set there. The container keeps the guard that `sentry::init` returns, and dropping it when your application exits sends the events still waiting. That matters for console commands, which often fail just before they exit.

The error handler logs every failure at the `error` level, so failures arrive in Sentry along with the errors you log yourself. Sentry's layer doesn't include the values you [add to the context](#adding-context). To send failures with those values, or to send failures somewhere a layer can't reach, register a [reporter](errors.md#reporting-errors), which may read the values with `context::all()`.

<a name="from-packages"></a>
### From packages

A package may add a layer through `app.logging()` in its [service provider's](providers.md) `register` method. `app.config()` holds the final configuration, so the package may decide whether to add its layer:

```rust
use laravel::container::Registrar;
use laravel::foundation::ServiceProvider;

impl ServiceProvider for TelemetryServiceProvider {
    fn register(&self, app: &mut Registrar) {
        if app.config().section::<TelemetryConfig>().enabled {
            app.logging().layer(telemetry_layer());
        }
    }
}
```

<a name="installing-the-logger-yourself"></a>
## Installing the logger yourself

Your application's binary installs the logger for every [console command](console.md), including `serve`. If you serve your application from your own code instead, install the logger yourself, and keep the guard it returns until your application stops. Dropping the guard writes any lines still waiting, and exports any waiting [spans](tracing.md):

```rust
let app = app::create();
let _logs = app.init_logging()?;
```
