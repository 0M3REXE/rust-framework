# Session

- [Introduction](#introduction)
    - [Configuration](#configuration)
- [Interacting With the Session](#interacting-with-the-session)
    - [Retrieving Data](#retrieving-data)
    - [Storing Data](#storing-data)
    - [Flash Data](#flash-data)
    - [Deleting Data](#deleting-data)
    - [Regenerating the Session ID](#regenerating-the-session-id)
- [Session Stores of Your Own](#session-stores-of-your-own)

<a name="introduction"></a>
## Introduction

Since HTTP driven applications are stateless, sessions provide a way to store information about the user across multiple requests. That user information is typically placed in a persistent store that can be accessed from subsequent requests.

Sessions are started by the `StartSession` middleware, which the `web` [middleware group](middleware.md#middleware-groups) includes, so every route in your web route file has one. API routes are stateless, and have none.

<a name="configuration"></a>
### Configuration

Your application's session configuration is the `session` section of its [configuration](configuration.md). The `driver` option defines where session data will be stored for each request:

- `cookie`, the default, keeps sessions in a secure, encrypted cookie, so they need no storage;
- `file` keeps sessions in `storage/framework/sessions`;
- `array` keeps sessions in memory, and is primarily used during testing.

Sessions last for `SESSION_LIFETIME` minutes of inactivity, 120 by default. Setting `SESSION_ENCRYPT=true` encrypts session data at rest, too.

> [!NOTE]
> A database session driver will arrive with Laravel Omega's database layer. Until then, you may [write a store of your own](#session-stores-of-your-own).

<a name="interacting-with-the-session"></a>
## Interacting With the Session

Like PHP Laravel's `$request->session()`, the session is reached through the request, in handlers and middleware alike:

```rust
use laravel::Request;

pub async fn show(request: Request) -> laravel::Result<String> {
    let name: Option<String> = request.session()?.get("name");

    Ok(format!("Hello, {}", name.as_deref().unwrap_or("stranger")))
}
```

Only routes in the `web` group have a session, started by its `StartSession` middleware, so `session()` returns a `Result`: elsewhere, such as on an `api` route, or in a global middleware, which runs before the `web` group's, it fails with a server error saying so. To check for a session instead, use `request.session().is_ok()`.

Changes you make to the session are saved when the response is sent.

<a name="retrieving-data"></a>
### Retrieving Data

The `get` method deserializes a value into the type you ask for, and returns `None` when it isn't there. Keys use "dot" notation to reach into nested data:

```rust
let name: Option<String> = session.get("name");
let theme: Option<String> = session.get("settings.theme");
let cart: Vec<u64> = session.get("cart.items").unwrap_or_default();
```

To determine if an item is present in the session, use `has`, which is `false` for `null` values, or `exists`, which is `true` even then:

```rust
if session.has("users") {
    // ...
}
```

To retrieve an item and delete it in a single statement, use `pull`:

```rust
let value: Option<String> = session.pull("key");
```

You may also retrieve all of the session's data with `all`.

<a name="storing-data"></a>
### Storing Data

To store data in the session, use `put`. Any `Serialize` value can be stored:

```rust
session.put("name", "Taylor");
session.put("cart.items", vec![1, 2, 3]);
```

<a name="flash-data"></a>
### Flash Data

Sometimes you may wish to store items in the session for the next request only. You may do so using the `flash` method. Flash data is primarily useful for short-lived status messages:

```rust
session.flash("status", "Task was successful!");

Ok(Redirect::back())
```

Or, flash it as part of the redirect, with [`with`](responses.md#redirecting-with-flashed-session-data):

```rust
Ok(Redirect::back().with("status", "Task was successful!"))
```

If you need to persist your flash data for several requests, you may use the `reflash` method, which keeps all of the flash data for an additional request. If you only need to keep specific flash data, use `keep`:

```rust
session.reflash();
session.keep(&["status", "error"]);
```

To store flash data for the current request only, use `now`:

```rust
session.now("status", "Task was successful!");
```

<a name="deleting-data"></a>
### Deleting Data

The `forget` method removes a piece of data from the session. To remove all data from the session, use `flush`:

```rust
session.forget("name");
session.flush();
```

<a name="regenerating-the-session-id"></a>
### Regenerating the Session ID

Regenerating the session ID is often done in order to prevent malicious users from exploiting a session fixation attack on your application. You should regenerate the session ID whenever a user logs in:

```rust
session.regenerate()?;
```

When a user logs out, use `invalidate`, which removes all data from the session and gives it a new ID:

```rust
session.invalidate()?;
```

The session also holds the user's [CSRF token](csrf.md), available as `session.token()`. Both methods give the session a new token, and `regenerate_token` replaces just the token.

<a name="session-stores-of-your-own"></a>
## Session Stores of Your Own

If none of the built-in drivers fit your needs, such as when you'd like to keep sessions in Redis, implement the `SessionStore` trait:

```rust
use std::time::Duration;

use laravel::session::SessionStore;

pub struct RedisStore {
    // A connection pool...
}

impl SessionStore for RedisStore {
    async fn read(&self, id: &str, lifetime: Duration) -> laravel::Result<Option<String>> {
        // GET session:{id}
    }

    async fn write(&self, id: &str, payload: String, lifetime: Duration) -> laravel::Result<()> {
        // SET session:{id} payload EX lifetime
    }

    async fn destroy(&self, id: &str) -> laravel::Result<()> {
        // DEL session:{id}
    }
}
```

Stores that expire data themselves, like Redis, don't need to clean up expired sessions. Stores that don't, like files, also implement `collect_garbage`, which Laravel Omega calls now and then, as the session's `lottery` setting decides.

Then, tell `StartSession` to use your store:

```rust
use laravel::session::StartSession;

.with_middleware(|middleware, _| {
    middleware.replace(StartSession::with_store(RedisStore::new()));
})
```

Laravel Omega's own stores, `FileStore` and `ArrayStore`, are built on the same trait.
