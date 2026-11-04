# Broadcasting

- [Introduction](#introduction)
- [Configuration](#configuration)
- [Broadcasting events](#broadcasting-events)
    - [Channels](#channels)
    - [The payload](#the-payload)
    - [Custom broadcasts](#custom-broadcasts)
- [Authorizing subscriptions](#authorizing-subscriptions)
- [Receiving broadcasts](#receiving-broadcasts)
- [Dispatch options](#dispatch-options)
- [One-off broadcasts](#one-off-broadcasts)
- [Queues and transactions](#delivery-and-transactions)
- [Testing](#testing)

<a name="introduction"></a>
## Introduction

Many applications show data that changes while the user is looking at it: an order that ships, a deploy that finishes, a teammate who joins a room. Rather than poll for changes, your application can broadcast its [events](events.md) to the browser over WebSockets, and the page updates the moment the event happens.

Laravel Rust publishes events to a [Reverb](https://reverb.laravel.com) server, which holds the WebSocket connections. Browsers subscribe to channels with Laravel Echo, or with Inertia's [live props](inertia.md#broadcast-new-values). Anyone may subscribe to a public channel. Your application decides who may subscribe to private and presence channels.

<a name="configuration"></a>
## Configuration

`BROADCAST_CONNECTION` selects how Laravel Rust publishes:

| Connection | Publishes |
| --- | --- |
| `reverb` | To a Reverb server |
| `log` | Nowhere. It writes each broadcast's event name, channels, and payload to the log. The skeleton uses it for local development |
| `discard` | Nowhere, and logs nothing. A missing or empty `BROADCAST_CONNECTION` selects it |

To publish to Reverb, set the same application credentials that your Reverb server uses:

```ini
BROADCAST_CONNECTION=reverb
REVERB_APP_ID=my-app
REVERB_APP_KEY=my-key
REVERB_APP_SECRET=my-secret
REVERB_HOST=localhost
REVERB_PORT=8080
REVERB_SCHEME=http
```

Keep `REVERB_APP_SECRET` on the server. The browser needs only the application key.

Laravel Rust delivers broadcasts through your [queue](queues.md), so run a [queue worker](queues.md#running-the-worker) in production. `BROADCAST_QUEUE_CONNECTION` and `BROADCAST_QUEUE` choose where broadcasts go, and default to the default queue connection and queue.

<a name="broadcasting-events"></a>
## Broadcasting events

To broadcast an event, name its channels in its `#[event(broadcast(..))]` attribute:

```rust
use laravel::event::Event;

#[derive(Event)]
#[event(broadcast(private = "orders.{order_id}"))]
pub struct OrderShipped {
    pub order_id: i64,
    pub tracking_number: String,
    pub(crate) internal_note: String,
}
```

Then dispatch the event as usual, such as from the handler that ships the order:

```rust
OrderShipped {
    order_id: 42,
    tracking_number: "TRACK-123".into(),
    internal_note: "Packed by warehouse B".into(),
}
.dispatch()
.await?;
```

This publishes an `OrderShipped` event to the `private-orders.42` channel, with `order_id` and `tracking_number` in its payload. The event's [listeners](events.md#defining-listeners) still run as usual.

<a name="channels"></a>
### Channels

Use `public`, `private`, or `presence` to choose each channel's type, and repeat them to publish to several channels. Each `{field}` placeholder shows a field of the event, and may name a private field:

```rust
#[derive(Event)]
#[event(broadcast(
    name = "order.shipped",
    private = "orders.{order_id}",
    private = "users.{user_id}",
    public = "shipping",
))]
pub struct OrderShipped {
    pub order_id: i64,
    pub user_id: i64,
}
```

The event's name defaults to the struct's name, such as `OrderShipped`. `name` replaces it. Use private channels for anything about one user or one order, because anyone may subscribe to a public channel.

<a name="the-payload"></a>
### The payload

The payload holds the event's `pub` fields, and leaves out private and `pub(crate)` fields, so `internal_note` above never reaches the browser. Each `pub` field must implement `Serialize`. To leave out a `pub` field, or to rename one, mark it:

```rust
#[derive(Event)]
#[event(broadcast(private = "orders.{order_id}"))]
pub struct OrderShipped {
    pub order_id: i64,
    #[event(rename = "trackingNumber")]
    pub tracking_number: String,
    #[event(skip)]
    pub warehouse: String,
}
```

Every subscriber receives the same payload, so broadcast only what every subscriber may see.

<a name="custom-broadcasts"></a>
### Custom broadcasts

When the channels or the payload need code, write `#[event(broadcast)]` and implement `Broadcast` yourself. `broadcast_on` returns the channels, and you may also implement `broadcast_with` for the payload, `broadcast_as` for the name, and `broadcast_when` to skip some dispatches:

```rust
use laravel::broadcast::{Broadcast, Channel};
use laravel::event::Event;
use serde_json::Value;

#[derive(Event)]
#[event(broadcast)]
pub struct OrderUpdated {
    pub order_id: i64,
    pub status: String,
    notify: bool,
}

impl Broadcast for OrderUpdated {
    fn broadcast_on(&self) -> laravel::Result<Vec<Channel>> {
        Ok(vec![Channel::private(format!("orders.{}", self.order_id))?])
    }

    fn broadcast_with(&self) -> laravel::Result<Value> {
        Ok(json!({ "id": self.order_id, "status": self.status }))
    }

    fn broadcast_when(&self) -> bool {
        self.notify
    }
}
```

`broadcast_with` returns a JSON object. When `broadcast_when` returns `false`, the event's listeners still run. To send new values for Inertia's live props, implement `broadcast_props`, as [Inertia](inertia.md#broadcast-new-values) describes.

<a name="authorizing-subscriptions"></a>
## Authorizing subscriptions

Before a browser may subscribe to a private or presence channel, your application must say yes. The skeleton registers channels in `src/routes/channels.rs`, and serves Echo's authorization requests at `POST /broadcasting/auth`. Each channel takes a pattern and a callback, which may take the same arguments as a [handler](handlers.md), such as `Auth` and `Params`.

Say your application has an `Order` [model](models.md), and each user belongs to a team through a `team_id` column. These routes let a user subscribe to their own orders, and to their team's presence channel:

```rust
use laravel::auth::Auth;
use laravel::broadcast::{Channels, Member};

pub fn routes(channel: &mut Channels) {
    channel.private("orders.{order}", order);
    channel.presence("teams.{team}", team);
}

async fn order(Params(order): Params<i64>, auth: Auth<User>) -> laravel::Result<bool> {
    let Some(user) = auth.user().await? else {
        return Ok(false);
    };

    let order = Order::find_or_fail(order).await?;

    Ok(order.user_id == user.id)
}

async fn team(Params(team): Params<i64>, auth: Auth<User>) -> laravel::Result<Option<Member>> {
    let Some(user) = auth.user().await? else {
        return Ok(None);
    };

    if user.team_id != team {
        return Ok(None);
    }

    Ok(Some(Member::new(user.id.to_string(), json!({ "name": user.name }))?))
}
```

A private channel's callback returns `true` to let the user subscribe. A presence channel's callback returns the `Member` that the channel's other subscribers see, or `None` to refuse. Return only the member information every subscriber may see.

Patterns leave out the `private-` or `presence-` prefix, and each `{parameter}` matches one dot-separated part of the channel name. A browser can't subscribe to a private or presence channel that you didn't register.

> [!WARNING]
> Registering a channel doesn't log anyone in. A callback that returns `true` without checking the user lets guests subscribe too.

The skeleton registers an `example-channel` that returns `true`. Replace it with your application's channels.

<a name="receiving-broadcasts"></a>
## Receiving broadcasts

In the browser, [Laravel Echo](https://github.com/laravel/echo) subscribes to channels and listens for events. With React, configure Echo once, then listen in a component with `useEcho`:

```js
import { configureEcho, useEcho } from '@laravel/echo-react';

configureEcho({ broadcaster: 'reverb' });

export function OrderStatus({ order }) {
    useEcho(`orders.${order.id}`, '.OrderShipped', (event) => {
        console.log(event.tracking_number);
    });

    // ...
}
```

`useEcho` subscribes to a private channel, and Echo sends the authorization request for you. `useEchoPublic` and `useEchoPresence` subscribe to the other kinds.

Put a dot before each event name, as in `'.OrderShipped'` or `'.order.shipped'`. Without the dot, Echo adds the `App.Events` namespace to the name, and never hears the event.

To reload or update Inertia props when an event arrives, use [live props](inertia.md#broadcast-new-values) instead.

<a name="dispatch-options"></a>
## Dispatch options

The browser whose request caused an event usually doesn't need to hear about it, because it already shows the change. To leave that browser out, dispatch the event with `broadcast::event` and `to_others`:

```rust
use laravel::broadcast;

broadcast::event(OrderShipped { order_id: 42, user_id: 7 }).to_others().await?;
```

`to_others` reads the socket ID that Echo and Inertia send in the request's `X-Socket-ID` header, and leaves out only that browser tab, not the user's other tabs. Outside a request, name the socket yourself with `except_socket("123.456")`.

`broadcast::event` runs the same dispatch as `dispatch`, listeners included, with these options:

| Method | Does |
| --- | --- |
| `to_others()` | Leaves out the browser that sent the current request |
| `except_socket(id)` | Leaves out this socket |
| `via(name)` | Publishes through this broadcast connection |
| `on_connection(name)`, `on_queue(name)` | Delivers through this queue connection, or on this queue |

<a name="one-off-broadcasts"></a>
## One-off broadcasts

To publish a message that isn't an application event, such as an export's progress, name the channel and send an event name and a payload. Say a job exports a report, and knows its `export_id`:

```rust
use laravel::broadcast;

broadcast::private(format!("exports.{export_id}"))
    .send("export.progress", json!({ "percent": 75 }))
    .await?;
```

`broadcast::public`, `broadcast::private`, and `broadcast::presence` take the channel name without its prefix. `send` delivers through the queue, as events do, and `send_now` publishes at once. Both take the options in [Dispatch options](#dispatch-options). Echo listens for this message as `'.export.progress'`.

A one-off broadcast doesn't dispatch an event, so no listener runs.

<a name="delivery-and-transactions"></a>
## Queues and transactions

Dispatching a broadcast event prepares its channels and payload, then queues a job that publishes them. If Reverb is down, the job retries. Like every job, it waits for the current [database transaction](queues.md#database-transactions) to commit, and a rollback discards it, so browsers never hear about data that rolled back.

To publish without the queue, replace `broadcast` with `broadcast_now`. Dispatch then publishes at once and returns Reverb's error if it fails. It doesn't wait for a transaction, unless you mark the event [`after_commit`](events.md#dispatching-events-after-commit), which holds the whole event, listeners included:

```rust
#[derive(Event)]
#[event(after_commit, broadcast_now(public = "orders"))]
pub struct OrderShipped {
    pub order_id: i64,
}
```

Most applications should keep the queue, so a Reverb outage doesn't fail the request. Use `broadcast_now` when the update must reach browsers without waiting for a worker.

<a name="testing"></a>
## Testing

`broadcast::fake()` records broadcasts instead of publishing them. The event's listeners still run:

```rust
use laravel::broadcast;
use laravel::testing::prelude::*;

#[laravel::test]
async fn shipping_an_order_broadcasts_it(app: Application) -> laravel::Result<()> {
    let broadcasts = broadcast::fake();

    OrderShipped {
        order_id: 42,
        tracking_number: "TRACK-123".into(),
        internal_note: "Packed by warehouse B".into(),
    }
    .dispatch()
    .await?;

    broadcasts.assert_broadcasted_where::<OrderShipped>(|event| {
        event.channels == ["private-orders.42"]
            && event.payload["tracking_number"] == "TRACK-123"
            && event.payload.get("internal_note").is_none()
    });

    Ok(())
}
```

The fake also provides `assert_broadcasted`, `assert_broadcasted_times`, `assert_not_broadcasted`, and `assert_nothing_broadcasted`. To check a one-off broadcast, read it by its event name:

```rust
let records = broadcasts.broadcasted_named("export.progress");

assert_eq!(records[0].channels, ["private-exports.42"]);
assert_eq!(records[0].payload, json!({ "percent": 75 }));
```

An [event fake](events.md#testing-events) records the event without broadcasting it, so use the broadcast fake on its own to test broadcasts.
