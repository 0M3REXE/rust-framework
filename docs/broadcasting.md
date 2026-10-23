# Broadcasting

- [Configuration](#configuration)
- [Broadcasting events](#broadcasting-events)
- [Custom broadcasts](#custom-broadcasts)
- [Dispatch options](#dispatch-options)
- [Delivery and transactions](#delivery-and-transactions)
- [Authorizing subscriptions](#authorizing-subscriptions)
- [Testing](#testing)
- [Current scope](#current-scope)

Broadcasting sends [events](events.md) to browsers connected to a Reverb server. Your application publishes over HTTP. Reverb owns the WebSocket connections, subscriptions, and presence membership.

<a name="configuration"></a>
## Configuration

Broadcasting is disabled until you select a connection with `BROADCAST_CONNECTION`. To publish to Reverb, configure the same application credentials that your Reverb server uses:

```dotenv
BROADCAST_CONNECTION=reverb
REVERB_APP_ID=my-app
REVERB_APP_KEY=my-key
REVERB_APP_SECRET=my-secret
REVERB_HOST=localhost
REVERB_PORT=8080
REVERB_SCHEME=http
```

Keep `REVERB_APP_SECRET` on the server. The browser needs the application key, not the secret. Use `https` when publishing over an untrusted network.

The typed configuration is `config.broadcast`. It defines named connections, their default, and optional delivery queue settings:

```rust
use laravel::config::broadcast::Reverb;
use laravel::config::{Config, Env};

pub fn configure(config: &mut Config, env: &Env) {
	config.broadcast.add_connection(
		"reverb",
		Reverb::from_env(env).endpoint("https://reverb.example.com"),
	);
	config.broadcast.default = Some("reverb".into());
	config.broadcast.queue_connection = Some("redis".into());
	config.broadcast.queue = Some("broadcasts".into());
}
```

`BROADCAST_QUEUE_CONNECTION` and `BROADCAST_QUEUE` set the same queue defaults from the environment. Without them, delivery jobs use the default queue connection and its default queue. Set `config.broadcast.default = None` to disable delivery.

The default Reverb origin is `http://localhost:8080`, with a ten-second request timeout. An endpoint is an HTTP or HTTPS origin without a path, query, or credentials. The selected default connection's settings are validated at startup, without opening a network connection. An unreachable Reverb server fails delivery, not application startup.

<a name="broadcasting-events"></a>
## Broadcasting events

Add broadcast channels to an event's attribute:

```rust
use laravel::event::Event;

#[derive(Event)]
#[event(broadcast(private = "orders.{order_id}"))]
pub struct OrderShipped {
	pub order_id: u64,
	pub tracking_number: String,
	internal_note: String,
}
```

Dispatch the event as usual:

```rust
OrderShipped {
	order_id: 42,
	tracking_number: "TRACK-123".into(),
	internal_note: "Packed by warehouse B".into(),
}.dispatch().await?;
```

The broadcast event is named `OrderShipped`. Its channel is `private-orders.42`, and its payload contains `order_id` and `tracking_number`. The private `internal_note` stays out of the payload. Local event listeners still run, even when the event has no browser subscribers.

Only unrestricted `pub` fields enter the default payload. Private fields, `pub(crate)` fields, and `pub(super)` fields do not. Each included field must implement `serde::Serialize`. The event itself needs no `Serialize`, `Deserialize`, or `Clone` implementation.

Use field attributes to skip or rename a public field:

```rust
#[derive(Event)]
#[event(broadcast(private = "orders.{order_id}"))]
pub struct OrderShipped {
	pub order_id: u64,
	#[event(rename = "trackingNumber")]
	pub tracking_number: String,
	#[event(skip)]
	pub internal_reference: String,
}
```

Channel attributes support `public`, `private`, and `presence`. Repeat them to publish to several channels. A channel placeholder names a field on the event, including a private field, and formats it with `Display`. Unknown fields fail compilation. Write `{{` or `}}` for literal braces, though those characters are not valid in a delivered channel name.

```rust
#[derive(Event)]
#[event(broadcast(
	name = "order.shipped",
	private = "orders.{order_id}",
	private = "users.{user_id}",
	public = "shipping",
))]
pub struct OrderShipped {
	pub order_id: u64,
	pub user_id: u64,
}
```

`name` overrides the default struct name. Event names are exact, without a module namespace. An Echo client listens to this custom name with a leading dot:

```javascript
Echo.channel('shipping').listen('.order.shipped', event => {
	console.log(event.order_id);
});
```

Broadcast events must be named-field or unit structs without generic parameters. Ordinary events keep their existing generic support.

<a name="custom-broadcasts"></a>
## Custom broadcasts

Use bare `#[event(broadcast)]` with an implementation of `Broadcast` when channels or payloads need application logic. The derive still supplies the default name and public-field payload. Implement only the methods you need:

```rust
use laravel::broadcast::{Broadcast, Channel};
use laravel::event::Event;
use serde_json::{Value, json};

#[derive(Event)]
#[event(broadcast)]
pub struct OrderUpdated {
	pub order_id: u64,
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

`broadcast_on` is required. An empty channel list skips delivery. `broadcast_when` defaults to `true`; returning `false` skips broadcasting without suppressing local listeners. `broadcast_as` defaults to the struct name. `broadcast_with` defaults to the public fields and must return a JSON object.

A custom payload does not remove the default payload's serialization requirements. Mark a nonserializable public field with `#[event(skip)]` or make it private.

<a name="dispatch-options"></a>
## Dispatch options

`broadcast::event` uses the same dispatcher as an event's `dispatch` method. Its builder provides broadcast-specific options:

```rust
use laravel::broadcast;

broadcast::event(order_shipped)
	.to_others()
	.via("reverb")
	.on_connection("redis")
	.on_queue("broadcasts")
	.await?;
```

`via` selects a broadcast connection. `on_connection` selects a queue connection. `on_queue` selects a queue. Both forms run local listeners once. Dropping an unawaited builder does nothing.

`to_others` reads the request's `X-Socket-ID` when the dispatch is awaited, before any transaction deferral. That ID is stored separately from the public payload. Reverb excludes that socket, not every connection belonging to the same user. With no header, nobody is excluded. A supplied ID must have the form `digits.digits`.

Outside HTTP, set the excluded socket explicitly with `.except_socket("123.456")?` before awaiting the builder.

<a name="delivery-and-transactions"></a>
## Delivery and transactions

Broadcast preparation and queueing run before ordinary event listeners. Preparation or enqueueing errors stop dispatch. A later listener failure does not undo a broadcast job already accepted by the queue.

When the event executes, the dispatcher evaluates its condition, channels, name, and public payload once. It stores the result in a framework-owned delivery job. The worker never deserializes the original event or reevaluates its application methods. Credentials come from the worker's current configuration, not from the stored job.

Start a [queue worker](queues.md#running-the-worker) for the connection and queue receiving the delivery jobs:

```shell
cargo run -- queue:work redis --queue=broadcasts
```

Delivery jobs allow three attempts, with one-second and five-second backoffs. Reverb requests have no additional HTTP retry loop. The `sync` queue connection publishes in the dispatching process, without worker retries.

Like other queued jobs, a delivery job waits for the current database transaction to commit and is discarded on rollback. Its public payload is already frozen when held for commit. To delay the whole event, including payload preparation and local listeners, add `after_commit`:

```rust
#[derive(Event)]
#[event(after_commit, broadcast(public = "orders"))]
pub struct OrderShipped {
	pub order_id: u64,
}
```

To bypass the queue, replace `broadcast` with `broadcast_now`. Immediate broadcasting does not wait for a transaction unless the whole event has `after_commit`. An immediate publish error is returned from dispatch.

`dispatch_background` keeps its [background-event](events.md#background-dispatch) lifecycle: errors are reported rather than returned, and shutdown can cancel the task. Inside a transaction, queued background broadcasts begin after commit. A rollback discards them. They do not make background events durable before enqueueing.

After-commit queueing is not an atomic database-to-queue handoff. A process failure after commit but before enqueueing can lose a broadcast. A timeout after Reverb accepts a publish can lead to duplicate delivery on retry. Publishing to more than 100 channels uses multiple requests; a later failure can leave earlier channels delivered. Concurrent workers can deliver events out of order. Include an application revision in the payload when subscribers need to reject stale updates.

Channel wire names allow up to 200 ASCII letters, digits, or `_ - = @ , . ;`. Event names allow up to 200 bytes and cannot start with the reserved `pusher:` prefix. Reverb enforces its configured message-size limit. Delivery jobs and failed jobs store the public payload, so protect queue storage appropriately.

<a name="authorizing-subscriptions"></a>
## Authorizing subscriptions

Public channels need no authorization endpoint. Private and presence channels require a signed grant for each socket and channel. Register channel routes in `src/routes/channels.rs`:

```rust
use laravel::OrAbort;
use laravel::broadcast::{Channels, Member};
use laravel::container::Inject;
use laravel::http::Request;
use laravel::routing::Params;
use serde_json::json;

pub fn routes(channel: &mut Channels) {
	channel.private("orders.{order}", authorize_order);
	channel.presence("rooms.{room}",
		|Params(room): Params<u64>, rooms: Inject<Rooms>, request: Request| async move {
			let account = request.extension::<CurrentAccount>().or_abort(401)?;
			if !rooms.can_join(account.id, room).await? {
				return Ok(None);
			}
			Ok(Some(Member::new(account.id.to_string(), json!({
				"name": account.display_name,
			}))?))
		},
	);
}

async fn authorize_order(
	Params(order): Params<u64>,
	orders: Inject<Orders>,
	request: Request,
) -> laravel::Result<bool> {
	let account = request.extension::<CurrentAccount>().or_abort(401)?;
	orders.can_view(account.id, order).await
}
```

`Orders`, `Rooms`, and `CurrentAccount` are application types. Application middleware must establish the account from a trusted session or credential. A channel registration does not authenticate anyone: `Ok(true)` grants access even without a signed-in account. Never use a submitted user ID as proof of identity. Presence member information is visible to other subscribers, so return only public fields.

Wire the file into application routing:

```rust
.with_routing(|routing, _| {
	routing.channels(routes::channels::routes);
})
```

This installs `POST /broadcasting/auth` in the `web` group, with sessions and CSRF protection. The skeleton registers an empty channel file, denying every subscription until you add handlers. Authorization requests preserve session flash data intended for the next navigation.

Channel callbacks accept the same extractors as HTTP handlers, including `Inject<T>`, `Section<T>`, and `Request`. `Params<T>` reads channel captures rather than the HTTP endpoint's parameters. Scalar, tuple, and deserializable struct parameters work as they do in [routing](routing.md#route-parameters). A body-reading extractor such as `Request` must be last. The request retains its original URI, middleware extensions, session, and input.

Patterns use logical names without `private-` or `presence-`. Matching is case-sensitive and covers the whole name. A `{parameter}` occupies one nonempty dot-separated segment. Literals have no wildcard or regular-expression behavior. Registrations are tried in order; the first matching registration decides access. Private handlers return `laravel::Result<bool>`, and presence handlers return `laravel::Result<Option<Member>>`. `false` and `None` deny with 403, without trying later registrations. Unknown channels, unsupported channel kinds, and encrypted channels are denied too. Callback and extractor errors follow normal HTTP error handling.

The endpoint accepts form or JSON `socket_id` and `channel_name` strings. Malformed supported channel names and socket IDs return 400 before invoking a callback. A private handler can authorize only private subscriptions, and a presence handler can authorize only presence subscriptions. The server constructs and signs the response; submitted member data and connection selectors cannot change it. Responses use `Cache-Control: no-store, private`.

Echo uses `/broadcasting/auth` by default. Same-origin browser requests pass the existing origin check. Otherwise, configure Echo's `auth.headers` with the current `X-CSRF-TOKEN`, or use another [supported CSRF mechanism](csrf.md#sending-the-token). CSRF protection is not an access check.

For a custom path, middleware, or broadcast connection, register the registry as an ordinary POST handler instead of using `routing.channels`:

```rust
let mut channels = Channels::default().via("secondary");
routes::channels::routes(&mut channels);
route.post("/realtime/auth", channels).middleware(AuthenticateAccount);
```

Place this route in the appropriate web or API route file. Cookie-based endpoints should retain the web group's CSRF protection. Bearer-token endpoints must verify credentials through application middleware or callbacks. The default signing connection is `config.broadcast.default`; `via` selects another connection server-side. It must match the Reverb application used by the browser.

<a name="testing"></a>
## Testing

Use `broadcast::fake()` to record public payloads without enqueueing or publishing delivery jobs. Local listeners still run:

```rust
let broadcasts = laravel::broadcast::fake();

OrderShipped { /* ... */ }.dispatch().await?;

broadcasts.assert_broadcasted_where::<OrderShipped>(|event| {
	event.channels == ["private-orders.42"]
		&& event.payload["order_id"] == 42
		&& event.payload.get("internal_note").is_none()
});
```

The fake also provides `assert_broadcasted`, `assert_broadcasted_times`, `assert_not_broadcasted`, and `assert_nothing_broadcasted`. `broadcasted::<T>()` returns the public payload and metadata for each broadcast of that event type.

Keep the fake handle alive while exercising the application. Nested fakes restore their enclosing fake when dropped. Requests and application scopes share the recording; separate applications do not. Queued broadcasts are recorded at transaction commit, while immediate broadcasts are recorded in place.

An [event fake](events.md#testing-events) suppresses both broadcasting and local listeners. A [queue fake](queues.md#faking-the-queue) prevents queued delivery, but does not intercept `broadcast_now`. Use the [HTTP fake](http-client.md#testing) to inspect signed Reverb requests while exercising the real broadcast and queue paths.

<a name="current-scope"></a>
## Current scope

Reverb is the supported transport. Public, private, and presence publishing and channel subscription authorization are available. Identity and access decisions remain application-owned.

There is no WebSocket server, native Pusher or Ably configuration, Redis broadcasting bridge, encrypted-channel support, or model rehydration in this slice.
