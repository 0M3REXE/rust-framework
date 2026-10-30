# Rate limiting

- [Introduction](#introduction)
- [Defining limits](#defining-limits)
    - [How attempts become available again](#how-attempts-become-available-again)
- [Throttling routes](#throttling-routes)
    - [Who a throttle counts](#who-a-throttle-counts)
    - [Several limits](#several-limits)
    - [One limit for every client](#one-limit-for-every-client)
    - [Choosing a limit for each request](#choosing-a-limit-for-each-request)
    - [Responses](#responses)
- [Limiting your own code](#limiting-your-own-code)
    - [Counting only some attempts](#counting-only-some-attempts)
    - [Outside a request](#outside-a-request)
- [Testing](#testing)

<a name="introduction"></a>
## Introduction

A rate limit allows a number of attempts within a span of time, such as 60 requests a minute. Laravel Omega counts attempts in your default [cache store](cache.md), so every server that shares the store shares the counts. The memory, database, and Redis stores support rate limiting. A [custom store](cache.md#custom-drivers) supports it when it implements `compare_and_swap`. The `Throttle` middleware limits requests to a route, and the functions in `laravel::rate_limit` limit any code you write:

```rust
use laravel::http::middleware::Throttle;
use laravel::rate_limit::Limit;

route.post("/messages", messages::store).middleware(Throttle::new(Limit::per_minute(60)));
```

<a name="defining-limits"></a>
## Defining limits

A `Limit` is a number of attempts and a span of time. It's `Copy`, so you can keep one in a `const`:

```rust
use laravel::rate_limit::Limit;
use laravel::time::ToSpan;

Limit::per_second(10);
Limit::per_minute(60);
Limit::per_hour(1_000);
Limit::per_day(10_000);
Limit::per(100, 5.minutes());

const LOGIN: Limit = Limit::per_minute(5);
```

A limit allows at least one attempt. `Limit::per_minute(0)` panics.

<a name="how-attempts-become-available-again"></a>
### How attempts become available again

Each client starts with all of a limit's attempts and gets them back one at a time. Take a client that makes all 60 of its `per_minute(60)` attempts in a few seconds. It gets one attempt back about a second later, and one more each second after that. A client that makes no attempts for a minute has all 60 again.

A client never makes more than the limit within any span of time. A client that uses all of `Limit::per_hour(1)` gets its next attempt exactly an hour later.

An attempt over the limit doesn't count. A client that keeps retrying while it's over the limit doesn't make its own wait longer.

<a name="throttling-routes"></a>
## Throttling routes

To limit the requests to a route, attach a `Throttle`. It goes anywhere [middleware](middleware.md) go: a route, a group, or the `web` and `api` groups:

```rust
use laravel::http::middleware::Throttle;
use laravel::rate_limit::Limit;

route.post("/messages", messages::store).middleware(Throttle::new(Limit::per_minute(60)));

.with_middleware(|middleware, _| {
    middleware.api(|api| {
        api.append(Throttle::new(Limit::per_minute(60)));
    });
})
```

A `Throttle` has the same constructors as a `Limit`: `per_second`, `per_minute`, `per_hour`, `per_day`, and `per`.

Routes with equal throttles share each client's count. A client that has made 60 requests to one route with `Throttle::new(Limit::per_minute(60))` gets a `429` from every other route with `Throttle::new(Limit::per_minute(60))`, in any group. To give a throttle its own counts, put it in a bucket:

```rust
route.post("/uploads", uploads::store).middleware(Throttle::new(Limit::per_minute(60)).bucket("uploads"));
```

Throttles share counts only when they have the same limits and the same bucket, or no bucket. Within a bucket, each client still has its own count.

When a route has throttles from several groups, each one counts the request. To keep a group's throttle off one route, use `without_middleware::<Throttle>()`.

<a name="who-a-throttle-counts"></a>
### Who a throttle counts

A throttle counts each logged-in user by their user type and their `auth_id()`, from any device or IP address. Users of different types with the same ID have separate counts. It counts each guest by IP address, as your [trusted proxies](middleware.md#trusting-proxies) report it.

The logged-in user is the one a [request guard](authentication.md) authenticated for the route, or else the session guard's user. A route without a session or a request guard, such as an `api` route without `Authenticate::via`, has only guests. Put a throttle after `Authenticate::via` to count the user it authenticates:

```rust
route
    .get("/api/me", users::me)
    .middleware(Authenticate::via::<ApiTokens>())
    .middleware(Throttle::new(Limit::per_minute(60)));
```

A throttle in global middleware runs before the session starts, so it counts every client by IP address.

<a name="several-limits"></a>
### Several limits

To require several limits at once, add them with `and`. A request must be within every limit. A request that one limit rejects doesn't count toward the others, so a burst that the minute's limit rejects doesn't use up the day's:

```rust
use laravel::rate_limit::Limit;

route
    .prefix("/exports")
    .middleware(Throttle::new(Limit::per_minute(10)).and(Limit::per_day(100)))
    .group(|route| {
        // ...
    });
```

<a name="one-limit-for-every-client"></a>
### One limit for every client

To count every client's requests together, call `global`. Give the throttle a bucket too, so that another route's global throttle with the same limit keeps its own count. This route allows 1,000 sign-ups a minute in total, whoever makes them:

```rust
route
    .post("/signups", signups::store)
    .middleware(Throttle::new(Limit::per_minute(1_000)).bucket("signups").global());
```

<a name="choosing-a-limit-for-each-request"></a>
### Choosing a limit for each request

To choose a limit from the request, write a [`#[middleware]` function](middleware.md#defining-middleware) that builds a `Throttle` and calls its `handle` method. The function can take services, `Auth`, and any other argument a handler can. To count a team's requests together, give each team its own bucket and make the throttle global:

```rust
use laravel::auth::Auth;
use laravel::http::middleware::Throttle;
use laravel::rate_limit::Limit;
use laravel::http::{Middleware, Next, Request, Response, middleware};

#[middleware]
pub async fn throttle_api(auth: Auth<User>, request: Request, next: Next) -> laravel::Result<Response> {
    match auth.user().await? {
        Some(user) if user.is_admin => Ok(next.run(request).await),
        Some(user) => {
            Throttle::new(Limit::per_minute(user.plan.requests_per_minute()))
                .bucket(format!("team:{}", user.team_id))
                .global()
                .handle(request, next)
                .await
        }
        None => Throttle::new(Limit::per_minute(10)).handle(request, next).await,
    }
}
```

Attach the function like any other middleware: `.middleware(throttle_api)`.

<a name="responses"></a>
### Responses

A throttled route's response says how many requests the client has left. When several throttles count a request, the headers report the one with the fewest left:

```text
X-RateLimit-Limit: 60
X-RateLimit-Remaining: 42
```

A request over the limit doesn't reach the handler. Its response is a `429 Too Many Requests` with two more headers. `Retry-After` is the number of seconds until the client's next request is allowed, and `X-RateLimit-Reset` is that time as a Unix timestamp:

```text
Retry-After: 3
X-RateLimit-Limit: 60
X-RateLimit-Remaining: 0
X-RateLimit-Reset: 1793212345
```

The `429` is a `TooManyAttempts` [error](errors.md). Like any error, it renders as JSON for requests that expect JSON, and as an error page otherwise. To render it your own way, register a renderer. Laravel Omega adds the rate limit headers to the renderer's response:

```rust
use laravel::rate_limit::TooManyAttempts;

.with_exceptions(|exceptions, _| {
    exceptions.render(|error: &TooManyAttempts, request, status| {
        let seconds = error.retry_after().as_secs().max(1);
        let page = request.inertia()?.render("Errors/TooManyAttempts", props! { seconds => seconds });

        Some((status, page).into_response())
    });
})
```

<a name="limiting-your-own-code"></a>
## Limiting your own code

The functions in `laravel::rate_limit` take a key that you choose and a `Limit`. `attempt` counts an attempt, and returns a `Quota` when it's within the limit or a `TooManyAttempts` when it isn't. The outer `Result` reports a cache failure, so in a handler `??` turns an attempt over the limit into the same `429` that `Throttle` responds with:

```rust
use laravel::rate_limit::{self, Limit};

pub async fn store(user: Authenticated<User>, message: Valid<NewMessage>) -> laravel::Result<Redirect> {
    let quota = rate_limit::attempt(&format!("messages:{}", user.id), Limit::per_minute(5)).await??;

    // `quota.remaining()` attempts are left...
}
```

Keys are hashed before they reach the cache, so any string is a valid key. The same key with different limits has separate counts.

<a name="counting-only-some-attempts"></a>
### Counting only some attempts

To count only some outcomes, check the limit first with `check`, which doesn't count an attempt, and count it afterward with `hit`. `clear` forgets a key's attempts. This login allows 5 failed attempts a minute for each email address and IP address, and forgets the failures when the user logs in:

```rust
use laravel::rate_limit::{self, Limit};

const LOGIN: Limit = Limit::per_minute(5);

pub async fn login(auth: Auth<User>, login: ValidRequest<Login>) -> laravel::Result<Redirect> {
    let key = login.throttle_key(login.request());
    rate_limit::check(&key, LOGIN).await??;

    if let Err(error) = auth.attempt(&login.email, &login.password).await {
        rate_limit::hit(&key, LOGIN).await?;
        return Err(error);
    }

    rate_limit::clear(&key, LOGIN).await?;

    Ok(Redirect::intended(dashboard::show, ()))
}
```

<a name="outside-a-request"></a>
### Outside a request

Outside a handler, match the result instead. A [queued job](queues.md) can release itself until the limit allows it to run:

```rust
use laravel::mail;

async fn handle(self, attempt: &Attempt) -> laravel::Result<()> {
    match rate_limit::attempt("newsletter", Limit::per_second(14)).await? {
        Ok(_) => {
            mail::to(&self.email).send(Newsletter { issue: self.issue }).await?;
        }
        Err(too_many) => attempt.release(too_many.retry_after()),
    }

    Ok(())
}
```

A job that releases itself often needs a `retry_for`, as [Queues](queues.md#releasing-deleting-and-failing) describes.

<a name="testing"></a>
## Testing

Each test application has its own memory cache, so counts don't carry over between tests. To test what happens later, [travel in time](testing.md) rather than wait:

```rust
use laravel::rate_limit::TooManyAttempts;
use laravel::time::ToSpan;

#[laravel::test]
async fn messages_are_throttled(app: Application) {
    for _ in 0..60 {
        app.post("/messages").await.assert_ok();
    }

    app.post("/messages")
        .await
        .assert_status(429)
        .assert_header("x-ratelimit-remaining", "0")
        .assert_error::<TooManyAttempts>();

    app.travel(2.minutes());
    app.post("/messages").await.assert_ok();
}
```

Requests from a test come from `127.0.0.1`. Use `with_ip` to send one from another client, and `acting_as` to send one as a logged-in user.
