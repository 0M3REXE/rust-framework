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

[Redis](https://redis.io) is a fast key-value store, and a good home for counters, leaderboards, locks, and state that every server shares. Laravel Rust gives you named Redis connections, configured like [database connections](database.md), on top of the [`redis`](https://docs.rs/redis) crate.

Redis support is the `redis` Cargo feature, which is off by default. Enable it in your `Cargo.toml`:

```toml
[dependencies]
laravel-rust = { path = "../rust-framework", features = ["redis"] }
```

Without the feature, the `laravel::redis` module doesn't exist. The [cache](cache.md#the-redis-store), [sessions](session.md#redis-sessions), and [queues](queues.md#redis) can also keep their data in Redis, with their `redis` store or driver.

<a name="configuration"></a>
## Configuration

Your application's Redis settings live in `config.redis`. It defines two connections: `default`, which most code uses, and `cache`, which the cache store uses. Both read the same environment variables, and the defaults suit a local Redis server:

| Connection | URL | Database, when the URL doesn't name one |
| --- | --- | --- |
| `default` | `REDIS_URL`, or `redis://127.0.0.1:6379` | `REDIS_DB`, or 0 |
| `cache` | `REDIS_URL`, or `redis://127.0.0.1:6379` | `REDIS_CACHE_DB`, or 1 |

The cache uses its own database, so clearing the cache doesn't erase your application's data. A database in the URL, such as the `2` in `redis://redis.internal:6379/2`, applies to both connections instead, so leave it out unless you want them to share one.

Put everything else in the URL. `redis://` connects over TCP, `rediss://` over TLS, and `redis+unix:///run/redis.sock` over a Unix socket. Credentials go in the URL too:

```ini
REDIS_URL=rediss://app:secret@redis.internal:6380
```

Percent-encode the characters that mean something in a URL, such as `@`, `:`, `/`, and `#`, so the password `p@ss` becomes `p%40ss`.

To add a connection, edit the skeleton's `src/config/redis.rs` [config file](configuration.md#config-files). This one adds a `reports` connection:

```rust
// src/config/redis.rs
use laravel::config::redis::{ConnectionConfig, Redis};
use laravel::config::{self, Env};

#[config::section]
fn redis(env: &Env) -> Redis {
    let mut redis = Redis::from_env(env);

    redis.add_connection("reports", ConnectionConfig::new("redis://reports.internal:6379").database(2));

    redis
}
```

Each connection waits up to 1 second to connect and 5 seconds for each command's response. The defaults are fine for most applications, and a `ConnectionConfig`'s `connect_timeout` and `response_timeout` methods change them, as in `.response_timeout(10.seconds())`.

<a name="clusters"></a>
### Clusters

For a [Redis Cluster](https://redis.io/docs/latest/operate/oss_and_stack/management/scaling/), list some of its nodes. The client discovers the rest:

```rust
redis.add_connection("sessions", ConnectionConfig::cluster([
    "redis://10.0.0.1:6379",
    "redis://10.0.0.2:6379",
]));
```

A cluster has only database 0. Commands that touch several keys, and transactions, must keep their keys in one hash slot, so give related keys a hash tag, such as `{user:42}:name` and `{user:42}:email`. Cluster connections don't support [blocking commands](#blocking-commands) or [Pub / Sub](#pubsub).

<a name="running-commands"></a>
## Running commands

Import the `Commands` trait, then call any Redis command as a method on a connection. This handler counts a post's views and returns the new count:

```rust
use laravel::redis::{self, Commands};

pub async fn view(Params(id): Params<i64>) -> laravel::Result<Json<isize>> {
    let views = redis::default_connection()?.incr(format!("post:{id}:views"), 1).await?;

    Ok(Json(views))
}
```

Each method returns a fixed Rust type, such as `Option<String>` for `get`, `Vec<String>` for `lrange`, `isize` for `incr`, `bool` for `exists`, and `HashMap<String, String>` for `hgetall`. A missing key is `None` or an empty collection, not an error:

```rust
redis::default_connection()?.set("name", "Taylor").await?;

let name = redis::default_connection()?.get("name").await?;
let names = redis::default_connection()?.lrange("names", 5, 10).await?;
```

To give a key a lifetime, use `set_ex(key, value, seconds)` or `expire(key, seconds)`. They take whole seconds, not a span such as `5.minutes()`.

Redis stores strings, so serialize structured values yourself, for example as JSON:

```rust
use laravel::redis::{self, Commands};

#[derive(Serialize, Deserialize)]
pub struct Preferences {
    pub theme: String,
}

let mut redis = redis::default_connection()?;

redis.set("preferences:42", serde_json::to_string(&Preferences { theme: "dark".into() })?).await?;

let preferences: Option<Preferences> = redis
    .get("preferences:42")
    .await?
    .map(|json| serde_json::from_str(&json))
    .transpose()?;
```

<a name="choosing-a-connection"></a>
### Choosing a connection

`redis::default_connection()` returns the default connection, and `redis::connection` returns one by name:

```rust
use laravel::redis::{self, Commands};

let mut reports = redis::connection("reports")?;

reports.hset("report:42", "status", "done").await?;
reports.expire("report:42", 3600).await?;
```

Every lookup of a name returns a handle to the same connection, which all requests share, and looking it up doesn't open it. Its first command does, so connection errors show up there. Lookups are cheap, so look connections up where you use them rather than keeping them in a struct.

<a name="other-commands-and-return-types"></a>
### Other commands and return types

For another return type, such as bytes, call the method through `client::AsyncCommands`, which lets you choose the type:

```rust
use laravel::redis::{self, client::AsyncCommands};

let mut redis = redis::default_connection()?;

let avatar: Option<Vec<u8>> = AsyncCommands::get(&mut redis, "avatar:42").await?;
```

For a command that has no method, build it with `command`, add its arguments with `arg`, and await it. Give the reply's type, or write `let () =` when you don't need the reply:

```rust
let info: String = redis.command("CLIENT").arg("INFO").await?;
```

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

The `pipeline` method sends many commands in one round trip. Redis runs them in order, but other clients' commands may run between them. Mark a command with `ignore` to leave its result out, and write `let () =` when you need no results:

```rust
let () = redis::default_connection()?
    .pipeline(|pipe| {
        for i in 0..1000 {
            pipe.set(format!("key:{i}"), i).ignore();
        }
    })
    .await?;
```

<a name="lua-scripts"></a>
## Lua scripts

A Lua script runs on the server as one atomic operation, and can read values while it runs. Pass the script to `eval`, then add keys with `key` and other values with `arg`. The script reads them as `KEYS` and `ARGV`. This script increments a counter, and increments a second counter once the first passes five:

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

Every request shares one connection per name, so a blocking command such as `BLPOP` would make every other request's commands wait, and a `WATCH` would apply to other requests' transactions. Run these commands on a dedicated connection instead:

```rust
use laravel::redis::{self, Commands};

let mut worker = redis::default_connection()?.dedicated().await?;

let job = worker.blpop("queue:default", 5.0).await?; // Option<[String; 2]>
```

`dedicated` opens a new connection to the same server and database, with no response timeout, and closes it when you drop it. It never reconnects, so if it fails, open another one.

<a name="pubsub"></a>
## Pub / Sub

Redis can send messages from one process to many others. Call `publish` on any connection to send a message to a channel's subscribers. The message may be any type that implements `Serialize`. Strings and numbers go as plain text, and structs as JSON:

```rust
use laravel::redis;

#[derive(Serialize, Deserialize)]
pub struct OrderShipped {
    pub id: i64,
}

redis::default_connection()?.publish("orders", OrderShipped { id: 42 }).await?;
redis::default_connection()?.publish("news", "We're open").await?;
```

`subscribe` opens a connection of its own and returns its messages as a stream. A subscriber runs until you stop it, so subscribe from a [console command](console.md):

```rust
use laravel::redis;
use laravel::stream::StreamExt;

let mut messages = redis::default_connection()?.subscribe("orders").await?;

while let Some(message) = messages.next().await {
    let order: OrderShipped = message.json()?;

    // Handle the shipped order...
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

Pass a slice, such as `&["orders", "refunds"]`, to subscribe to several channels. `psubscribe("users.*")` subscribes to every channel that matches a pattern. Dropping the stream unsubscribes.

If a subscription loses its connection, it reconnects and subscribes again for up to 30 seconds, then ends the stream, and with it your `while let` loop. Redis doesn't keep messages for subscribers, so a message published while the subscription reconnects is lost. For messages that must arrive, use a [queue](queues.md) instead.

<a name="lost-connections"></a>
## Lost connections

When Redis restarts, fails over, or stops answering, the next command opens a new connection. After a failover, the new connection reaches the new primary, and a command the old primary refused runs there instead of failing, since it never ran. When Redis restarts or stops answering, the command that was running fails, unless it's a read such as `GET` or `HGETALL`, which runs once more on the new connection. Laravel Rust never repeats a write that may already have run, so handle errors from writes where retrying matters.

<a name="managing-connections-at-runtime"></a>
## Managing connections at runtime

You may add or replace connections while the application runs, such as from a `booted` hook in `src/app.rs`:

```rust
use laravel::config::redis::ConnectionConfig;
use laravel::redis::RedisManager;

Application::configure().booted(async |app| {
    app.resolve::<RedisManager>().await?.add_connection(
        "reports",
        ConnectionConfig::new("redis://reports.internal:6379"),
    );

    Ok(())
});
```

Handlers and commands may call `redis::manager().add_connection(..)`. Lookups after that use the new configuration, and handles you looked up before keep the old connection until you drop them.
