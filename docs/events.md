# Events

Events describe something that happened. A plain Rust struct carries the data, and async listener functions do the work that follows. Register listeners explicitly or discover functions marked with `#[listener]`.

## Defining Events and Listeners

Events need no derives or framework trait. Their data must be `Send + Sync + 'static`, so use owned values rather than borrowing from a request:

```rust
pub struct OrderPlaced {
    pub order_id: u64,
    pub email: String,
}
```

A listener's first argument is `Event<T>`, followed by up to fifteen `Inject<T>` service arguments. Listeners return `()` or `laravel::Result<()>`:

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

`Event<T>` dereferences to your struct. Each listener receives a read-only handle to the same event; cloning the handle doesn't clone its payload. The event itself doesn't need `Clone` or `Serialize`.

Listeners inherit the dispatching task's application context, including configuration, tracing, context values and `once` memos. Their injected services are the same shared instances handlers receive. A missing service returns a dispatch error naming the listener and the service.

## Registering Listeners

Register listeners in `src/app.rs` with `with_events`. The event type is inferred from the function's first argument:

```rust
Application::configure()
    .with_events(|events, _config| {
        events.listen(send_receipt);
        events.listen(record_order);
    })
```

Functions and closures are supported. Closures may capture shared application state and must be `Send + Sync + 'static`.

Packages register listeners through a provider's matching hook:

```rust
use laravel::event::Dispatcher;

fn events(&self, events: &mut Dispatcher, config: &Config) {
    events.listen(send_receipt);
}
```

Every provider's `events` hook runs in provider order, then the application's `with_events` callbacks run in the order they were added. Configuration is final, but services have not been built. Listeners resolve their dependencies when they execute. The framework registers the configured dispatcher as a service before providers register services.

Registration happens during startup. Runtime dispatch reads the registry, so independent requests may dispatch concurrently. Registering the same listener twice runs it twice.

## Discovering Tagged Listeners

Mark a listener with the attribute:

```rust
use laravel::event::{Event, listener};

#[listener]
async fn record_order(event: Event<OrderPlaced>, audit: Inject<AuditLog>) {
    audit.record_order(event.order_id).await;
}
```

Enable discovery from the crate containing those listeners:

```rust
Application::configure()
    .with_events(|events, _| {
        events.discover(env!("CARGO_CRATE_NAME"));
    })
```

The application skeleton enables this in `src/app.rs`. You can put tagged functions in any compiled application module, such as `src/listeners/`; declare modules with `mod` as usual. An unreferenced source file is not compiled and cannot be discovered. Generic, unsafe and non-async listeners are unsupported.

Discovery is opt-in per crate, per application. It doesn't activate tagged listeners from dependency crates. A package may opt into its own tagged functions by calling `discover(env!("CARGO_CRATE_NAME"))` from its provider's `events` hook. An unregistered package provider doesn't activate those listeners.

Each discovery call appends listeners in fully qualified Rust-path order. Repeating discovery for the same crate does nothing. Explicit listeners before or after that call retain their registration order. Register a tagged function either through discovery or explicitly; doing both runs it twice.

## Dispatching Events

Use `laravel::event::dispatch` from a handler, service or console command:

```rust
use laravel::event;

event::dispatch(OrderPlaced {
    order_id: order.id,
    email: order.email.clone(),
}).await?;
```

Dispatch awaits each listener sequentially, in registration order. Only listeners for that exact Rust type run. No listeners means success. Listeners may dispatch other events.

You must await the future to execute the listeners. To handle failure locally without failing the request:

```rust
if let Err(error) = event::dispatch(order_placed).await {
    laravel::report(error);
}
```

Outside a request or command, run dispatch inside an application scope:

```rust
app.scope(event::dispatch(order_placed)).await?;
```

## Failures and Cancellation

The first listener error stops dispatch and returns unchanged to the caller. Later listeners do not run, and earlier side effects are not undone. Returning the error from an HTTP handler uses the normal exception reporting and rendering behavior.

There is no propagation-control API. Returning `Ok(())` early skips that listener's own work; other listeners still run. Put authorization and validation before the operation that raises an event.

Cancelling the dispatch future drops the current listener's future and skips remaining listeners. This happens naturally when an enclosing request times out. Event dispatch provides no transaction or rollback guarantee.

## Background Dispatch

When a request should finish before listeners do, dispatch explicitly in the background:

```rust
event::dispatch_background(order_placed)?;
```

This schedules work immediately, without `.await`. Its result only indicates whether the work could be scheduled. It preserves the caller's context and tracing span. Listener errors and panics are reported through the application's exception handler; the first failure still skips later listeners.

The server waits for admitted background events during graceful shutdown, up to its configured deadline, then cancels remaining work. New background dispatches are rejected once shutdown begins. A Tokio runtime is required.

Background events run in the current process. They have no durable storage, retries or guarantee of completion if the process exits. Console commands and custom runtimes do not wait for background work before exiting; use awaited dispatch when completion is required.
