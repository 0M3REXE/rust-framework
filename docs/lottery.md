# Lottery

- [Introduction](#introduction)
- [Drawing](#drawing)
    - [Session cleanup odds](#session-cleanup-odds)
- [Testing](#testing)

<a name="introduction"></a>
## Introduction

Sometimes you only want code to run for a share of your requests: logging extra detail for 1 request in 100, or rolling a [feature](feature-flags.md) out to 1 user in 10. A lottery decides whether something happens, with odds such as 1 in 100. Laravel Rust uses one itself to clean up expired [sessions](session.md#the-database-session-table) on 2 requests in 100.

<a name="drawing"></a>
## Drawing

`Lottery::odds(wins, out_of)` holds the odds, and `draw` returns `true` when the draw wins. You may draw anywhere in your application, such as in a handler or middleware:

```rust
use laravel::lottery::Lottery;

if Lottery::odds(1, 100).draw() {
    tracing::info!("This request was sampled.");
} else {
    // The other 99 requests in 100...
}
```

Each draw is random and independent of the others.

<a name="session-cleanup-odds"></a>
### Session cleanup odds

`Lottery` is a plain value, so a config section can hold one. The session config's `lottery` field sets the odds of cleaning up expired sessions, and is 2 in 100 by default. The default is fine for most applications. To change it, set the field in your session config file:

```rust
// src/config/session.rs
use laravel::config::session::Session;
use laravel::config::{self, Env};
use laravel::lottery::Lottery;

#[config::section]
fn session(env: &Env) -> Session {
    Session {
        lottery: Lottery::odds(1, 50),
        ..Session::from_env(env)
    }
}
```

<a name="testing"></a>
## Testing

Random results make tests flaky, so you may decide the result of every draw in a test:

```rust
use laravel::lottery::Lottery;
use laravel::testing::prelude::*;

#[laravel::test]
async fn sampled_requests_are_logged(app: Application) {
    Lottery::always_win();

    app.get("/").await.assert_ok();
}
```

These functions decide the draws in the test's application, including the session cleanup draw and the draws in your features:

```rust
// Every draw wins, whatever its odds...
Lottery::always_win();

// Every draw loses, whatever its odds...
Lottery::always_lose();

// The next draw wins, then one loses, then draws are random again...
Lottery::fix([true, false]);

// Draws are random again...
Lottery::determine_results_normally();
```

Each test gets its own application, so one test's `always_win` doesn't change the draws in another test running in parallel.

`Lottery::fix` hands its results to the application's draws in the order they happen, whichever code draws. In an HTTP test, middleware such as [`ShareFeatures`](feature-flags.md#sharing-features-with-pages) may draw before your handler does. To pin one feature's value, use [`feature::fake`](feature-flags.md#testing) instead.
