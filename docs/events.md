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
    - [Faking selected events](#faking-selected-events)
    - [Fake lifetime and isolation](#fake-lifetime-and-isolation)

<a name="introduction"></a>
## Introduction

Events let you decouple the parts of your application. When something happens, such as a customer placing an order, you dispatch an event, and any number of listeners react to it independently. Your order code doesn't need to know that a receipt gets emailed or an audit log gets written.

In Laravel Omega, an event is a plain Rust struct that carries the data, and listeners are async functions. Mark a listener with `#[listener]` and Laravel Omega discovers it for you, or register functions and closures yourself.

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

async fn send_receipt(
    event: Event<OrderPlaced>,
    mailer: Inject<Mailer>,
) -> laravel::Result<()> {
    mailer.send_receipt(event.order_id, &event.email).await?;
    Ok(())
}
```

`Event<T>` dereferences to your struct. Every listener shares the same payload, so your event doesn't need `Clone` or `Serialize`.

Listeners run in the dispatching task's application context, so configuration, tracing, and `once` memos work as usual, and injected services are the same instances your handlers receive. If a service is missing, dispatch returns an error naming the listener and the service.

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

Closures work too, as long as they're `Send + Sync + 'static`. If you register the same listener twice, it runs twice.

Packages register listeners through `app.events()` in their service provider's `register` method:

```rust
fn register(&self, app: &mut Registrar) {
    app.events().listen(send_receipt);
}
```

Providers register their listeners first, in provider order. Laravel Omega then discovers the application's tagged listeners, and finally your `with_events` callbacks run. Configuration is final at this point, but services aren't built yet, so listeners resolve their services when they run. Once the application is created, you can't add or remove listeners.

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

Laravel Omega discovers tagged functions in your application's library, the crate named `app` by `[lib] name = "app"` in the skeleton's `Cargo.toml`. Put them in any module, such as `src/listeners/`, as long as you declare the module with `mod` so it's compiled. The skeleton declares `pub mod listeners` and its listeners `pub`, so your tests can name a queued listener. Listeners must be async, and can't be generic or unsafe.

If your application's library has a different name, enable discovery for it:

```rust
Application::configure()
    .with_events(|events, _| {
        events.discover(env!("CARGO_CRATE_NAME"));
    })
```

Packages opt in the same way, by calling `app.events().discover(env!("CARGO_CRATE_NAME"))` from their provider's `register` method. Laravel Omega registers discovered listeners once per crate, in Rust path order.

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

Listeners for that exact type run one after another, in registration order. They run only when you await the dispatch. Listeners may dispatch other events, and dispatching an event without listeners succeeds.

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

The `dispatch` and `dispatch_background` methods come from `#[derive(Event)]`. Types without the derive dispatch through the functions of the same name, such as `laravel::event::dispatch(order_placed)`, which is useful for types from other crates.

Boot hooks and service factories may dispatch events too. A listener that a factory waits for can't inject the service that factory is building, because that service doesn't exist yet. Resolving it fails as a [cycle](container.md#when-something-goes-wrong).

<a name="failures-and-cancellation"></a>
### Failures and cancellation

The first listener error stops dispatch, and `dispatch` returns that error to the caller unchanged. Later listeners don't run, and nothing undoes the work of earlier ones. If an HTTP handler returns the error, it goes through normal [exception handling](errors.md).

A listener can't stop propagation, so put authorization and validation before the operation that raises the event. If the dispatch future is cancelled, such as when a request times out, the current listener is dropped and the rest don't run.

A listener that runs inside a [database transaction](database.md#transactions) can't query that transaction's connection, because the listener has no access to the transaction. Such a query returns an error straight away. Listeners can't roll the transaction back either. When a listener needs the committed data, [hold it until the transaction commits](#database-transactions). When its writes must commit or roll back with the transaction, do that work in the code that holds `tx`, not in a listener.

<a name="background-dispatch"></a>
### Background dispatch

When a request should finish without waiting for its listeners, dispatch in the background:

```rust
order_placed.dispatch_background()?;
```

There's no `.await`. The call schedules the work immediately with the caller's context and tracing span, and its result says only whether scheduling succeeded. The application's exception handler reports listener errors and panics, and the first failure still skips later listeners.

Inside a database transaction, [queued listeners](#queued-listeners) and [after-commit listeners](#handling-events-after-commit) wait for the commit, and a rollback discards them. The event's other listeners start straight away.

During graceful shutdown, the server waits for background events up to its deadline, then cancels the rest. [Console commands](console.md#background-work) wait the same way when they finish. Once shutdown begins, `dispatch_background` rejects new events. Background dispatch requires a Tokio runtime.

> [!WARNING]
> Background events run in the current process, with no durable storage or retries. Nested command invocations, test command invocations, and custom runtimes don't wait for them, so await `dispatch` when completion matters.

<a name="queued-listeners"></a>
## Queued listeners

When a listener does slow work, such as sending an email or calling another service, you may run it on the [queue](queues.md) instead of in the dispatch. Mark the listener with `#[listener(queued)]`:

```rust
use laravel::container::Inject;
use laravel::event::{Event, listener};

#[listener(queued)]
async fn send_receipt(event: Event<OrderPlaced>, mailer: Inject<Mailer>) -> laravel::Result<()> {
    mailer.send_receipt(event.order_id, &event.email).await
}
```

Dispatching the event now pushes a job holding the event, and a [worker](queues.md#running-the-worker) runs the listener with a copy decoded from the queue. The queue stores the event as JSON, so the event derives Serde's `Serialize` and `Deserialize`:

```rust
#[derive(Event, Serialize, Deserialize)]
pub struct OrderPlaced {
    pub order_id: i64,
    pub email: String,
}
```

A queued listener runs like a [job](queues.md#creating-jobs). After the event, it can take services as `Inject<T>`, [config sections](configuration.md#your-own-config-sections) as `Section<T>`, and an [`&Attempt`](queues.md#inside-a-job), in any order. The `&Attempt` lets the listener release, delete, or fail its job.

The event's other listeners run in the dispatch as usual. If the connection can't take the job, the dispatch returns the connection's error. On the `sync` connection, the listener runs in the dispatch, and its error fails the dispatch. Inside a [database transaction](#database-transactions), the job waits for the commit, as every [queued dispatch](queues.md#database-transactions) does.

Laravel Omega discovers queued listeners in your `app` crate, as it does other tagged listeners. The attribute turns the function into a unit struct of the same name, so you may also register it yourself with `events.listen(send_receipt)`.

<a name="queue-options"></a>
### Queue options

`#[listener(queued, ..)]` takes the [options of `#[job]`](queues.md#job-options), such as `queue`, `tries`, `backoff`, `timeout`, `debounce_for`, and `name`, plus `connection` and `delay`:

```rust
#[listener(queued, connection = "redis", queue = "emails", delay = 10.minutes(), tries = 3, backoff = 1.minutes())]
async fn send_receipt(event: Event<OrderPlaced>, mailer: Inject<Mailer>) -> laravel::Result<()> {
    // ...
}
```

The queue stores the job under the listener's path, such as `app::listeners::send_receipt`, unless you give it a `name`. As with jobs, give a stable name before you move or rename a listener whose jobs may already be queued.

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

To test the listener itself, run its job with [`app.job(..)`](queues.md#testing-a-job):

```rust
app.job(Queued::<send_receipt>::new(OrderPlaced { order_id: 42, email: "taylor@example.com".into() }))
    .await
    .assert_succeeded();
```

An [event fake](#testing-events) records the event without running any listener, so nothing is queued.

<a name="database-transactions"></a>
## Database transactions

Listeners often send emails or call other services. Inside a database transaction, that work could act on data that later rolls back. To prevent this, Laravel Omega can hold an event, or individual listeners, until the transaction commits.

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

When only some listeners should wait, mark those listeners instead:

```rust
use laravel::container::Inject;
use laravel::event::{Event, listener};

#[listener(after_commit)]
async fn send_receipt(event: Event<OrderPlaced>, mailer: Inject<Mailer>) -> laravel::Result<()> {
    mailer.send_receipt(event.order_id).await
}
```

To register one yourself, use `events.listen_after_commit(send_receipt)`. The event's other listeners still run immediately, in registration order. Each marked listener waits for the outermost transaction to commit, and Laravel Omega discards it if the transaction rolls back. With no transaction in progress, a marked listener runs in turn like any other. In a background dispatch, the marked listeners run in their own background task once the transaction commits.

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

You may also use `assert_not_dispatched::<T>()`, `assert_nothing_dispatched()`, and `assert_not_dispatched_where`, which checks that no payload matches a predicate. A failing assertion names the event type and how many of that type were dispatched. To inspect payloads yourself, `events.dispatched::<OrderPlaced>()` returns a `Vec<Event<OrderPlaced>>` in dispatch order.

Fakes check that your code emits an event. Test listeners themselves separately, with normal dispatch and test implementations of their services.

<a name="faking-selected-events"></a>
### Faking selected events

To fake only some events, select their types before exercising the application:

```rust
let events = event::fake()
    .only::<OrderPlaced>()
    .only::<OrderCancelled>();
```

Other events run their listeners normally and aren't recorded. `assert_nothing_dispatched` checks only the selected types.

To fake every event except some, use `except`. The excepted events run their listeners as usual:

```rust
let events = event::fake().except::<OrderShipped>();
```

<a name="fake-lifetime-and-isolation"></a>
### Fake lifetime and isolation

The fake stays active while its handle is alive. Dropping it restores normal dispatch:

```rust
{
    let events = event::fake();
    order_placed.dispatch().await?;
    events.assert_dispatched::<OrderPlaced>();
}

// Listeners run again.
another_order_placed.dispatch().await?;
```

Fakes belong to the application, so they cover its requests, commands, and scopes, and separate test applications never share one. Nested fakes keep separate recordings, and the newest one is in control until you drop it. `#[laravel::test]` provides the application context for you. With an application you create yourself, install and use the fake inside `app.scope(async || { ... })`.

A faked `dispatch_background` records the event before returning and doesn't run listeners. Dispatches rejected at shutdown aren't recorded. Inside a transaction, the fake records [`#[event(after_commit)]`](#dispatching-events-after-commit) events when the transaction commits, and not at all if it rolls back.
