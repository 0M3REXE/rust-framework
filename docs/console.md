# Console

- [Introduction](#introduction)
- [Serving Your Application](#serving-your-application)
    - [Stopping Gracefully](#stopping-gracefully)
    - [Logging](#logging)
- [Listing Routes](#listing-routes)
- [Generating an Encryption Key](#generating-an-encryption-key)
- [Serving the Application Yourself](#serving-the-application-yourself)

<a name="introduction"></a>
## Introduction

In PHP Laravel, Artisan is the command line interface included with the framework. In Laravel Omega, your application's own binary is its console. Run without a command, it serves your application. Given one, it runs that command instead:

```shell
cargo run                          # serve the application
cargo run -- route:list            # run a command
cargo run -- list                   # list every command
```

Because commands run inside your application's binary, they see exactly what your application sees: its routes, its configuration and its providers. The `--` tells Cargo that what follows is for your application rather than for Cargo itself.

<a name="serving-your-application"></a>
## Serving Your Application

The `serve` command, which runs when you don't name a command, boots your application and serves it on `127.0.0.1:8000`, until you press Ctrl+C:

```shell
cargo run
cargo run -- serve --host=0.0.0.0 --port=8080
```

The host and port come from the `server` section of your [configuration](configuration.md#the-built-in-sections), set by the `SERVER_HOST` and `SERVER_PORT` environment variables, and the options override them. In a container, listen on every interface with `SERVER_HOST=0.0.0.0`. If your application can't boot, such as when a service fails to build, the command explains why and exits, rather than serving a broken application.

<a name="stopping-gracefully"></a>
### Stopping Gracefully

When the server is told to stop, by Ctrl+C or by the `SIGTERM` that process managers, container orchestrators and deploy tools send, it stops accepting connections and gives requests in progress time to finish:

```text
INFO laravel::server: Stopping: finishing requests in progress, for up to 20s
INFO laravel::server: Stopped
```

[Event streams](responses.md#event-streams), which may stay open indefinitely, end as the server begins to stop, and browsers reconnect to the new one. After `SERVER_SHUTDOWN_TIMEOUT` seconds, 20 by default, unfinished handlers return `503` and remaining response bodies are cut off. Keep this deadline below your process manager's termination grace period, so the application has time to stop itself.

<a name="logging"></a>
## Logging

Every command installs your application's [logger](logging.md) first, from its `logging` configuration. While serving, your application logs a line for every request, with its status and duration, along with any failures. `LOG_LEVEL`, or `RUST_LOG`, controls what's shown, `info` by default:

```shell
LOG_LEVEL=debug cargo run
```

<a name="listing-routes"></a>
## Listing Routes

The `route:list` command lists every route your application defines, including those its packages add:

```shell
cargo run -- route:list
```

| Option | What it does |
| --- | --- |
| `-v` | Shows each route's middleware. |
| `--path=admin` | Only lists routes whose URI contains `admin`. |
| `--handler=users` | Only lists routes whose handler's path contains `users`. |
| `--json` | Prints the routes as JSON, for other tools to read. |

<a name="generating-an-encryption-key"></a>
## Generating an Encryption Key

The `key:generate` command sets `APP_KEY` in your `.env` file to a new, random [encryption key](encryption.md). If you don't have a `.env` file yet, it starts from your `.env.example`:

```shell
cargo run -- key:generate
```

If a key is already set, the command refuses to replace it, since everything encrypted with the old key, such as your users' sessions, would become unreadable. If you really mean to, pass `--force`. To print a new key without writing it anywhere, pass `--show`.

<a name="serving-the-application-yourself"></a>
## Serving the Application Yourself

If you'd rather serve your application from code of your own, such as alongside other services in one process, use `serve`. Unlike `Application::run`, this async entry point doesn't load `.env` into the process environment or install logging. It still reads `.env` for the application's typed configuration.

```rust
#[tokio::main]
async fn main() -> std::io::Result<()> {
    app::create().serve("0.0.0.0:8080").await
}
```

Or take the underlying Axum router, and serve it however you like. Boot the application first, so its services are ready before the first request:

```rust
let app = app::create();
app.boot().await?;

let router = app.into_router();
```
