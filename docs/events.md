# Events

- [Introduction](#introduction)
- [Defining events and listeners](#defining-events-and-listeners)
- [Registering listeners](#registering-listeners)
- [Discovering tagged listeners](#discovering-tagged-listeners)
- [Dispatching events](#dispatching-events)
    - [Failures and cancellation](#failures-and-cancellation)
    - [Background dispatch](#background-dispatch)
- [Broadcasting events](broadcasting.md)
- [Queued listeners](#queued-listeners)
    - [Queue options](#queue-options)
    - [Listener structs](#listener-structs)
    - [Testing queued listeners](#testing-queued-listeners)
- [Database transactions](#database-transactions)
    - [Dispatching events after commit](#dispatching-events-after-commit)
    - [Handling events after commit](#handling-events-after-commit)
    - [Commit behavior](#commit-behavior)
- [Testing events](#testing-events)
    - [Testing a listener](#testing-a-listener)
    - [Faking selected events](#faking-selected-events)
    - [Fake lifetime and isolation](#fake-lifetime-and-isolation)

<a name="introduction"></a>
## Introduction

Events let the parts of your application react to each other without depending on each other. When a customer places an order, your order code dispatches one event, and any number of listeners react to it. One emails the receipt, another writes the audit log, and the order code doesn't need to know about either.

An event is a plain Rust struct, and a listener is an async function. Mark a listener with `#[listener]` and Laravel Omega discovers it for you, or register functions and closures yourself.

<a name="defining-events-and-listeners"></a>
## Defining events and listeners

An event is a struct that derives `Event`. Its data must be `Send + Sync + 'static`, so use owned values instead of borrowing from a request:

```rust
use laravel::event::Event;

#[derive(Event)]
pub struct OrderPlaced {
    pub order_id: u64,
    pub email: String,
}
```

A listener takes an `Event<T>` as its first argument. Up to fifteen `Inject<T>` services and [config sections](configuration.md#your-own-config-sections) as `Section<T>` may follow, in any order. The listener returns `()` or `laravel::Result<()>`:

```rust
use laravel::container::Inject;
use laravel::event::Event;
use laravel::mail;

async fn send_receipt(event: Event<OrderPlaced>, orders: Inject<Orders>) -> laravel::Result<()> {
    let order = orders.find(event.order_id).await?;

    mail::to(&event.email).send(OrderReceipt { order }).await?;
    Ok(())
}
```

`Event<T>` dereferences to your struct. Every listener shares the same payload, so your event doesn't need `Clone` or `Serialize`. Listeners run in the dispatching task's application context and receive the same service instances as your handlers. If a service is missing, dispatch returns an error naming the listener and the service.

<a name="registering-listeners"></a>
## Registering listeners

To register listeners yourself, use `with_events` in `src/app.rs`. The event type is inferred from each function's first argument:

```rust
Application::configure()
    .with_events(|events, _config| {
        events.listen(send_receipt);
        events.listen(record_order);
    })
```

Closures work too, as long as they're `Send + Sync + 'static`. If you register the same listener twice, it runs twice. Packages call `app.events().listen(send_receipt)` in their service provider's `register` method.

Providers register their listeners first, in provider order. Then come the application's tagged listeners, then your `with_events` callbacks. Services aren't built yet at this point, so listeners resolve their services when they run. Once the application is created, you can't add or remove listeners.

<a name="discovering-tagged-listeners"></a>
## Discovering tagged listeners

Instead of registering a listener by hand, you may mark it with the `#[listener]` attribute:

```rust
use laravel::container::Inject;
use laravel::event::{Event, listener};

#[listener]
async fn record_order(event: Event<OrderPlaced>, audit: Inject<AuditLog>) {
    audit.record_order(event.order_id).await;
}
```

Laravel Omega discovers tagged functions in your application's library, the crate named `app` by `[lib] name = "app"` in the skeleton's `Cargo.toml`. Put them in any module, such as `src/listeners/`, and declare the module with `mod` so it's compiled. The skeleton declares `pub mod listeners` and its listeners `pub`, so your tests can name a queued listener. Listeners must be async, and can't be generic or unsafe.

If your application's library has a different name, enable discovery for it by calling `events.discover(env!("CARGO_CRATE_NAME"))` in `with_events`. Packages opt in by calling `app.events().discover(env!("CARGO_CRATE_NAME"))` from their provider's `register` method. Laravel Omega registers discovered listeners once per crate, in Rust path order.

> [!WARNING]
> Don't also pass a tagged listener to `listen`, or it will run twice.

<a name="dispatching-events"></a>
## Dispatching events

Dispatch an event from a handler, service, or console command by calling `dispatch` on it:

```rust
OrderPlaced {
    order_id: order.id,
    email: order.email.clone(),
}.dispatch().await?;
```

Listeners for that exact type run one after another, in registration order, and only when you await the dispatch. Listeners may dispatch other events. Dispatching an event without listeners succeeds.

To handle a failure without failing the request, report it yourself:

```rust
if let Err(error) = order_placed.dispatch().await {
    laravel::report(error);
}
```

Outside a request or command, dispatch inside an application scope:

```rust
app.scope(async || order_placed.dispatch().await).await?;
```

`#[derive(Event)]` provides the `dispatch` and `dispatch_background` methods. For types without the derive, such as types from other crates, call the functions of the same name, such as `laravel::event::dispatch(order_placed)`.

Boot hooks and service factories may dispatch events too. A listener that a factory waits for can't inject the service that factory is building. Resolving it fails as a [cycle](container.md#when-something-goes-wrong).

<a name="failures-and-cancellation"></a>
### Failures and cancellation

The first listener error stops dispatch, and `dispatch` returns that error unchanged. Later listeners don't run, and nothing undoes the work of earlier ones. If an HTTP handler returns the error, it goes through normal [exception handling](errors.md). A listener can't stop propagation, so put authorization and validation before the operation that raises the event. If the dispatch future is cancelled, such as when a request times out, the current listener is dropped and the rest don't run.

A listener that runs inside a [database transaction](database.md#transactions) can't query that transaction's connection or roll it back. Such a query returns an error immediately. When a listener needs the committed data, [hold it until the transaction commits](#database-transactions). When writes must commit or roll back with the transaction, do them in the code that holds `tx`, not in a listener.

<a name="background-dispatch"></a>
### Background dispatch

When a request should finish without waiting for its listeners, dispatch in the background:

```rust
order_placed.dispatch_background()?;
```

There's no `.await`. The call schedules the work immediately with the caller's context and tracing span, and its result says only whether scheduling succeeded. The application's exception handler reports listener errors and panics, and the first failure still skips later listeners. Background dispatch requires a Tokio runtime.

Inside a database transaction, [queued listeners](#queued-listeners) and [after-commit listeners](#handling-events-after-commit) wait for the commit, and a rollback discards them. The event's other listeners start immediately. During graceful shutdown, the server waits for background events up to its deadline, then cancels the rest. [Console commands](console.md#background-work) wait the same way when they finish. Once shutdown begins, `dispatch_background` rejects new events.

> [!WARNING]
> Background events run in the current process, with no durable storage or retries. Nested command invocations, test command invocations, and custom runtimes don't wait for them, so await `dispatch` when completion matters.

<a name="queued-listeners"></a>
## Queued listeners

When a listener does slow work, such as sending an email or calling another service, run it on the [queue](queues.md) with `#[listener(queued)]`:

```rust
use laravel::container::Inject;
use laravel::event::{Event, listener};
use laravel::mail;

#[listener(queued)]
async fn send_receipt(event: Event<OrderPlaced>, orders: Inject<Orders>) -> laravel::Result<()> {
    let order = orders.find(event.order_id).await?;

    mail::to(&event.email).send(OrderReceipt { order }).await?;
    Ok(())
}
```

Dispatching the event now pushes a job holding the event, and a [worker](queues.md#running-the-worker) runs the listener with a copy decoded from the queue. The queue stores the event as JSON, so the event must also derive Serde's traits: `#[derive(Event, Serialize, Deserialize)]`.

A queued listener runs like a [job](queues.md#creating-jobs). After the event, it can take `Inject<T>` services, `Section<T>` [config sections](configuration.md#your-own-config-sections), and an [`&Attempt`](queues.md#inside-a-job), in any order. The `&Attempt` lets the listener release, delete, or fail its job.

The event's other listeners run in the dispatch as usual. If the connection can't take the job, the dispatch returns the connection's error. On the `sync` connection, the listener runs in the dispatch, and its error fails the dispatch. Inside a [database transaction](#database-transactions), the job waits for the commit, as every [queued dispatch](queues.md#database-transactions) does. Laravel Omega discovers queued listeners like other tagged listeners. The attribute turns the function into a unit struct of the same name, so you may also register it yourself with `events.listen(send_receipt)`.

<a name="queue-options"></a>
### Queue options

`#[listener(queued, ..)]` takes the [options of `#[job]`](queues.md#job-options), such as `queue`, `tries`, `backoff`, `timeout`, `debounce_for`, and `name`, plus `connection` and `delay`:

```rust
#[listener(queued, connection = "redis", queue = "emails", delay = 10.minutes(), tries = 3, backoff = 1.minutes())]
async fn send_receipt(event: Event<OrderPlaced>, orders: Inject<Orders>) -> laravel::Result<()> {
    // ...
}
```

The queue stores the job under the listener's path, such as `app::listeners::send_receipt`, unless you give it a `name`. Give a stable name before you move or rename a listener whose jobs may already be queued.

<a name="listener-structs"></a>
### Listener structs

When a queued listener needs more than `handle`, put `#[listener(queued)]` on the impl of a unit struct. The impl has an async `handle` function and may add these associated functions, none of which take `self`:

| Function | Takes | Purpose |
| --- | --- | --- |
| `handle` | `Event<T>`, then services, config sections, and an `&Attempt` | Handles the event on the worker |
| `failed` | `Event<T>`, then an `&laravel::Error`, services, config sections, and an `&Attempt` | Cleans up once the job [fails for good](queues.md#handling-failures) |
| `should_queue` | `&T` | Returns `false` to skip the listener for this event |
| `middleware` | `&T` | Returns the [job middleware](queues.md#job-middleware) the job runs inside |
| `debounce_id` | `&T` | Tells [debounced](queues.md#debounced-jobs) jobs apart. Needs `debounce_for` |

```rust
use laravel::container::Inject;
use laravel::event::{Event, listener};
use laravel::queue::IntoMiddleware;

pub struct RewardGiftCard;

#[listener(queued, queue = "rewards", tries = 3)]
impl RewardGiftCard {
    fn should_queue(event: &OrderPlaced) -> bool {
        event.total >= 5000
    }

    fn middleware(event: &OrderPlaced) -> impl IntoMiddleware {
        skip_closed_accounts(event.customer_id)
    }

    async fn handle(event: Event<OrderPlaced>, gift_cards: Inject<GiftCards>) -> laravel::Result<()> {
        gift_cards.reward(event.customer_id).await
    }

    async fn failed(event: Event<OrderPlaced>, error: &laravel::Error, slack: Inject<Slack>) -> laravel::Result<()> {
        slack.post(format!("Gift card for order {} failed: {error}", event.order_id)).await
    }
}
```

`should_queue` runs before the job is pushed, so a skipped listener never reaches the queue. Inside a database transaction, it runs once the transaction commits.

To handle only the latest of many events, give the listener `debounce_for` and a `debounce_id` that returns the event's key, such as a product ID:

```rust
pub struct ReindexProduct;

#[listener(queued, debounce_for = 30.seconds())]
impl ReindexProduct {
    fn debounce_id(event: &ProductUpdated) -> i64 {
        event.product_id
    }

    async fn handle(event: Event<ProductUpdated>, search: Inject<Search>) -> laravel::Result<()> {
        search.index(event.product_id).await
    }
}
```

Without `debounce_id`, every event of the type shares one debounce ID, and only the latest event runs. A listener function can't define `debounce_id`, so use a listener struct to debounce per key.

<a name="testing-queued-listeners"></a>
### Testing queued listeners

A queued listener pushes a `Queued<L>` job, which dereferences to the event. Use the [queue fake](queues.md#faking-the-queue) to check that dispatching the event queued the listener:

```rust
use laravel::event::Queued;

let queue = queue::fake();

// ...

queue.assert_pushed_where::<Queued<send_receipt>>(|job| job.order_id == 42 && job.queue() == "emails");
```

To test the listener itself, run it with [`app.listener`](#testing-a-listener). To check how one attempt ends, such as a release, run its job with [`app.job(..)`](queues.md#testing-a-job):

```rust
app.job(Queued::<send_receipt>::new(OrderPlaced { order_id: 42, email: "taylor@example.com".into() }))
    .await
    .assert_succeeded();
```

An [event fake](#testing-events) records the event without running any listener, so nothing is queued.

<a name="database-transactions"></a>
## Database transactions

A listener that sends an email inside a transaction could announce data that later rolls back. Laravel Omega can hold an event, or individual listeners, until the transaction commits.

<a name="dispatching-events-after-commit"></a>
### Dispatching events after commit

To hold every dispatch of an event, mark the event type with `#[event(after_commit)]`:

```rust
use laravel::event::Event;

#[derive(Event)]
#[event(after_commit)]
pub struct OrderPlaced {
    pub order_id: i64,
}
```

Dispatching it inside a [transaction](database.md#transactions) holds the event until the outermost transaction commits, and discards it if the transaction rolls back. With no transaction in progress, the event dispatches immediately:

```rust
connection.transaction(async |tx| {
    let order = tx.query("INSERT INTO orders (total) VALUES (?)").bind(total).insert().await?;
    OrderPlaced { order_id: order.last_insert_rowid() }.dispatch().await?;
    Ok(())
}).await?;
```

Inside the transaction, `dispatch` returns as soon as it holds the event. `dispatch_background` holds the event the same way and schedules it when the transaction commits. Generic event types can't wait for commit.

<a name="handling-events-after-commit"></a>
### Handling events after commit

When only some listeners should wait, mark those listeners with `#[listener(after_commit)]` instead, or register one yourself with `events.listen_after_commit(send_receipt)`. The event's other listeners still run immediately, in registration order. Each marked listener waits for the outermost transaction to commit, and Laravel Omega discards it if the transaction rolls back. With no transaction in progress, a marked listener runs in turn like any other. In a background dispatch, the marked listeners run in their own background task once the transaction commits.

<a name="commit-behavior"></a>
### Commit behavior

Held listeners run after the transaction commits and releases its connection, so they can query the committed data. They run in the order they were held, alongside other [`db::after_commit`](database.md#after-commit-work-from-business-logic) work, and follow the same rules:

- The transaction helper returns the first error as `laravel::db::AfterCommitError`. A background dispatch that can't be scheduled because the application is shutting down counts as an error. The data stays committed, and the transaction isn't retried.
- Work held in a savepoint waits for the outermost commit, and Laravel Omega discards it if that savepoint rolls back.
- Work belongs to the transaction of the current task, including tasks spawned with `task::spawn`. Manual transactions hold work only inside `tx.scope`.
- Held listeners finish even if the code that committed stops waiting, such as when a client disconnects. Graceful shutdown waits for them, up to its deadline.
- Held work lives in memory, so it's lost if the process exits before the listeners finish.

<a name="testing-events"></a>
## Testing events

Call `event::fake()` to record dispatched events without running their listeners, then make assertions on the handle it returns:

```rust
use laravel::Application;
use laravel::event;
use laravel::testing::MakesHttpRequests;

#[laravel::test]
async fn placing_an_order_dispatches_an_event(app: Application) {
    let events = event::fake();

    app.post("/orders")
        .json(serde_json::json!({ "product_id": 123 }))
        .await
        .assert_created();

    events.assert_dispatched::<OrderPlaced>();
    events.assert_dispatched_where::<OrderPlaced>(|event| event.order_id == 42);
    events.assert_dispatched_times::<OrderPlaced>(1);
}
```

You may also use `assert_not_dispatched::<T>()`, `assert_nothing_dispatched()`, and `assert_not_dispatched_where`, which checks that no payload matches a predicate. To inspect payloads yourself, `events.dispatched::<OrderPlaced>()` returns a `Vec<Event<OrderPlaced>>` in dispatch order.

<a name="testing-a-listener"></a>
### Testing a listener

To test one listener without the event's other listeners, pass the listener and an event to `app.listener`. The listener resolves its services as it would in a dispatch, so a [swapped](testing.md#swapping-services) fake takes the real service's place:

```rust
use laravel::Application;

#[laravel::test]
async fn orders_are_audited(app: Application) -> laravel::Result<()> {
    let audit = app.swap(AuditLog::fake());

    app.listener(record_order, OrderPlaced { order_id: 42, email: "taylor@example.com".into() }).await?;

    audit.assert_recorded(42);
    Ok(())
}
```

A listener that sends email with [`laravel::mail`](mail.md) needs no swap. Call [`mail::fake()`](mail.md#testing) before `app.listener`, then assert on the email it records.

`app.listener` returns the listener's error, or the error from resolving one of its services. It takes listener functions, closures, and [queued listeners](#queued-listeners). A queued listener pushes its job as a dispatch would. Tests use the `sync` connection, so the job runs before `app.listener` returns. The job doesn't run if the listener names another `connection` or a [queue fake](queues.md#faking-the-queue) is active.

<a name="faking-selected-events"></a>
### Faking selected events

To fake only some events, select their types before exercising the application:

```rust
let events = event::fake()
    .only::<OrderPlaced>()
    .only::<OrderCancelled>();
```

Other events run their listeners normally and aren't recorded. `assert_nothing_dispatched` checks only the selected types. To fake every event except some, use `except`, as in `event::fake().except::<OrderShipped>()`. The excepted events run their listeners as usual.

<a name="fake-lifetime-and-isolation"></a>
### Fake lifetime and isolation

The fake stays active while its handle is alive. Dropping the handle restores normal dispatch, so listeners run again. Fakes belong to the application, so they cover its requests, commands, and scopes, and separate test applications never share one. Nested fakes keep separate recordings, and the newest one is in control until you drop it. `#[laravel::test]` provides the application context for you. With an application you create yourself, install and use the fake inside `app.scope(async || { ... })`.

A faked `dispatch_background` records the event before returning and doesn't run listeners. Dispatches rejected at shutdown aren't recorded. Inside a transaction, the fake records [`#[event(after_commit)]`](#dispatching-events-after-commit) events when the transaction commits, and not at all if it rolls back.
