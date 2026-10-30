# Redis

- [Introduction](#introduction)
- [Configuration](#configuration)
    - [Clusters](#clusters)
- [Running commands](#running-commands)
    - [Choosing a connection](#choosing-a-connection)
    - [Other commands and return types](#other-commands-and-return-types)
- [Pipelines and transactions](#pipelines-and-transactions)
- [Lua scripts](#lua-scripts)
- [Blocking commands](#blocking-commands)
- [Pub / Sub](#pubsub)
- [Lost connections](#lost-connections)
- [Managing connections at runtime](#managing-connections-at-runtime)

<a name="introduction"></a>
## Introduction

[Redis](https://redis.io) gives your application a fast place for counters, queues, and shared state. Laravel Omega gives you named Redis connections, configured like [database connections](database.md), on top of the [`redis`](https://docs.rs/redis) crate.

Redis support is the `redis` Cargo feature. It's off by default, so add it to your `Cargo.toml`:

```toml
[dependencies]
laravel-omega = { path = "../omega-framework", features = ["redis"] }
```

Without the feature, the `laravel::redis` module doesn't exist. Laravel Omega re-exports the `redis` crate as `laravel::redis::client`, so you use the same version the framework does.

The [cache](cache.md#the-redis-store), [sessions](session.md#redis-sessions), and [queues](queues.md#redis) can keep their data in Redis too, with their `redis` store or driver.

<a name="configuration"></a>
## Configuration

Your application's Redis settings live in `config.redis`. It defines two connections: `default`, which `redis::default_connection()` uses, and `cache`. By default, `cache` uses a separate database, so clearing the cache doesn't erase application data. Both read the same environment variables:

| Connection | URL | Database, when the URL doesn't name one |
| --- | --- | --- |
| `default` | `REDIS_URL`, or `redis://127.0.0.1:6379` | `REDIS_DB`, or 0 |
| `cache` | `REDIS_URL`, or `redis://127.0.0.1:6379` | `REDIS_CACHE_DB`, or 1 |

The URL holds everything else: `redis://` connects over TCP, `rediss://` over TLS, and `redis+unix:///run/redis.sock` over a Unix socket. Put credentials in the URL, as in `rediss://app:secret@redis.internal:6380`. Percent-encode the characters that mean something in a URL, such as `@`, `:`, `/`, and `#`, so the password `p@ss` becomes `p%40ss`.

A database in the URL, such as the `2` in `redis://redis.internal:6379/2` or `redis+unix:///run/redis.sock?db=2`, applies to both connections, and Laravel Omega ignores `REDIS_DB` and `REDIS_CACHE_DB`. The cache then shares that database with your application's data. In a config file, a connection's `database` replaces the database in its URL.

To add a connection, write a config file:

```rust
// src/config/redis.rs
use laravel::config::Env;
use laravel::config::redis::{ConnectionConfig, Redis};

pub fn config(env: &Env) -> Redis {
    let mut redis = Redis::from_env(env);

    redis.add_connection("reports", ConnectionConfig::new("redis://reports.internal:6379").database(2));

    redis
}
```

Then assign it in `src/config/mod.rs` with `config.redis = redis::config(env);`. `add_connection` replaces any existing connection with the same name, and `redis.connections` is an ordinary map.

Each connection has two timeouts:

| Setting | Default | Meaning |
| --- | --- | --- |
| `connect_timeout` | 1 second | How long opening the connection may take |
| `response_timeout` | 5 seconds | How long a command may wait for its response. `None` waits indefinitely |

TLS connections use rustls. Building the application installs rustls's `ring` crypto provider for the whole process, unless your application installed one first. To use another provider, such as `aws-lc-rs`, install it in `main` before the application starts.

<a name="clusters"></a>
### Clusters

For a [Redis Cluster](https://redis.io/docs/latest/operate/oss_and_stack/management/scaling/), list some of its nodes. The client discovers the rest:

```rust
redis.add_connection("sessions", ConnectionConfig::cluster([
    "redis://10.0.0.1:6379",
    "redis://10.0.0.2:6379",
]));
```

A cluster only has database 0, so setting another database is an error. Commands that touch several keys, and transactions, must keep their keys in one hash slot. Use a hash tag, such as `{user:42}:name` and `{user:42}:email`, to place keys together. Cluster connections don't support [blocking commands](#blocking-commands) or [Pub / Sub](#pubsub) yet.

<a name="running-commands"></a>
## Running commands

Import the `Commands` trait, then call any Redis command as a method on a connection:

```rust
use laravel::redis::{self, Commands};

redis::default_connection()?.set("name", "Taylor").await?;

let name = redis::default_connection()?.get("name").await?;
let names = redis::default_connection()?.lrange("names", 5, 10).await?;
```

Each method returns a fixed Rust type, such as `Option<String>` for `get`, `Vec<String>` for `lrange`, `isize` for `incr`, `bool` for `exists`, and `HashMap<String, String>` for `hgetall`. A missing key is `None` or an empty collection, not an error. Commands that take a lifetime have their own methods, such as `set_ex(key, value, seconds)` and `expire(key, seconds)`. They take whole seconds, not a span such as `5.minutes()`.

Redis stores strings, so serialize structured values yourself, for example as JSON:

```rust
redis.set(key, serde_json::to_string(&settings)?).await?;

let settings: Option<Settings> = redis.get(key).await?.map(|json| serde_json::from_str(&json)).transpose()?;
```

<a name="choosing-a-connection"></a>
### Choosing a connection

`redis::default_connection()` returns the default connection, and `redis::connection` returns one by name:

```rust
let visits = redis::connection("cache")?.incr("visits", 1).await?;
```

Looking up a connection never opens it. Its first command does, so connection errors surface there. Every lookup of a name returns a handle to the same connection, which all requests share. Lookups are cheap, so look connections up where you use them, and connections you [replace at runtime](#managing-connections-at-runtime) take effect.

Command methods take `&mut self`. A connection returned by a lookup satisfies that, and so does a `let mut` binding:

```rust
let mut redis = redis::connection("reports")?;
redis.hset("report:42", "status", "done").await?;
redis.expire("report:42", 3600).await?;
```

Handlers and services can also inject `Inject<laravel::redis::RedisManager>` and call `redis.default_connection()` or `redis.connection("cache")`. Code that holds the application, such as a `booted` hook, uses `app.resolve::<RedisManager>().await`.

<a name="other-commands-and-return-types"></a>
### Other commands and return types

The `Commands` methods use each command's most common return type. For another return type, such as bytes, call the method through `client::AsyncCommands`, which lets you choose:

```rust
use laravel::redis::client::{self, AsyncCommands};

let mut redis = redis::default_connection()?;
let avatar: Option<Vec<u8>> = AsyncCommands::get(&mut redis, "avatar:42").await?;
```

For a command that has no method, build it with `command`, add its arguments with `arg`, and await it:

```rust
let info: String = redis.command("CLIENT").arg("INFO").await?;
```

`command` decodes the reply into the type you give it. Write `let () =` when you don't need the reply.

<a name="pipelines-and-transactions"></a>
## Pipelines and transactions

The `transaction` method runs commands in one `MULTI` and `EXEC` transaction, so no other client's command runs between them. Add the commands in the closure, and the method returns their results:

```rust
use laravel::redis;

let (user_visits, total_visits): (i64, i64) = redis::default_connection()?
    .transaction(|tx| {
        tx.incr("user_visits", 1).incr("total_visits", 1);
    })
    .await?;
```

Redis runs the commands only once it receives the whole transaction, so one command can't use another's result. Use a [Lua script](#lua-scripts) for that.

The `pipeline` method sends many commands in one round trip. Redis runs them in order, but other clients' commands may run between them. Mark a command with `ignore` to leave its result out:

```rust
let () = redis::default_connection()?
    .pipeline(|pipe| {
        for i in 0..1000 {
            pipe.set(format!("key:{i}"), i).ignore();
        }
    })
    .await?;
```

Both methods decode their results into the type you give them, such as a tuple with one element for each command that isn't ignored. Rust can't infer that type, so write `let () =` when you don't need any results.

<a name="lua-scripts"></a>
## Lua scripts

A Lua script runs on the server as one atomic operation and can read values while it runs. Pass the script to `eval`, then add keys with `key` and other values with `arg`. The script reads them as `KEYS` and `ARGV`. This script increments a counter, and increments a second counter once the first passes five:

```rust
use laravel::redis;

let counter: i64 = redis::default_connection()?
    .eval(r#"
        local counter = redis.call("incr", KEYS[1])

        if counter > 5 then
            redis.call("incr", KEYS[2])
        end

        return counter
    "#)
    .key("first-counter")
    .key("second-counter")
    .await?;
```

See the [Redis documentation](https://redis.io/docs/latest/develop/programmability/eval-intro/) for more on scripting.

<a name="blocking-commands"></a>
## Blocking commands

Every lookup of a name shares one connection, so a blocking command such as `BLPOP` would make every other request's commands wait. A `WATCH` on the shared connection would also apply to other requests' transactions. Run these commands on a dedicated connection instead:

```rust
use laravel::redis::{self, Commands};

let mut worker = redis::default_connection()?.dedicated().await?;

let job = worker.blpop("queue:default", 5.0).await?; // Option<[String; 2]>
```

`dedicated` opens a new connection to the same server and database, without a response timeout. It closes when you drop it. It never reconnects, so if it fails, open another one.

<a name="pubsub"></a>
## Pub / Sub

Use `publish` on any connection to send a message to a channel's subscribers:

```rust
use laravel::redis;

redis::default_connection()?.publish("orders", OrderShipped { id: 42 }).await?;
redis::default_connection()?.publish("news", "We're open").await?;
```

The message can be any type that implements Serde's `Serialize`. `publish` sends strings, numbers, booleans, and fieldless enum variants as plain text, and structs, maps, and collections as JSON. It returns the number of subscribers that received the message.

`subscribe` opens a connection of its own and returns its messages as a stream. A subscriber runs until you stop it, so subscribe from a [console command](console.md):

```rust
use laravel::stream::StreamExt;
use laravel::redis;

let mut messages = redis::default_connection()?.subscribe("orders").await?;

while let Some(message) = messages.next().await {
    let order: OrderShipped = message.json()?;
}
```

Each `Message` has these methods:

| Method | Returns |
| --- | --- |
| `channel()` | The channel the message was published on |
| `pattern()` | The pattern it matched, for a pattern subscription, or `None` |
| `body()` | The message's bytes, as published |
| `text()` | The message as text |
| `json::<T>()` | The message deserialized from JSON |

Pass a slice, such as `&["orders", "refunds"]`, to subscribe to several channels. `psubscribe("users.*")` subscribes to every channel that matches a pattern. Dropping the stream unsubscribes and closes its connection.

If a subscription loses its connection, it reconnects and subscribes to the same channels again. It tries for up to 30 seconds, with a growing wait between attempts of up to 5 seconds, and logs a warning for each attempt. If it can't reconnect in that time, the stream ends, and so does your `while let` loop. Redis doesn't keep messages for subscribers, so any message published while the subscription reconnects is lost. For messages that must arrive, use a list or a stream instead.

<a name="lost-connections"></a>
## Lost connections

A connection is lost when its socket closes, such as when Redis restarts, when a command gets no response within the response timeout, or when the server answers `READONLY` after a failover demotes it to a replica. The command that was running fails. The next command opens a new connection, which looks up the host again and selects the same database, so it reaches the new primary. If Redis is unreachable, opening the connection tries three more times, waiting up to a second between attempts, before the command fails.

After a closed socket or a `READONLY` answer, reads such as `GET`, `HGETALL`, and `LRANGE` run once more on the new connection instead of failing. So do the writes that store the same values again: `SET` without options, `MSET`, and `HMSET`. Laravel Omega never repeats any other write, pipeline, transaction, or script, because the first attempt may already have run.

<a name="managing-connections-at-runtime"></a>
## Managing connections at runtime

You can add or replace connections while the application runs, such as from a `booted` callback:

```rust
use laravel::Application;
use laravel::config::redis::ConnectionConfig;
use laravel::redis::RedisManager;

Application::configure().booted(async |app| {
    app.resolve::<RedisManager>().await.add_connection(
        "reports",
        ConnectionConfig::new("redis://reports.internal:6379"),
    );

    Ok(())
});
```

Requests and commands can call `redis::manager().add_connection(...)`. Lookups after that use the new configuration. Connections you looked up before keep working with the old one, and it closes once you drop them. `manager.purge(name)` gives future lookups a new connection with the same configuration.
