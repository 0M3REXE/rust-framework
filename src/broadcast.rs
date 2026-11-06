//! Broadcast events to Reverb through the queue, or publish them immediately.
//!
//! `#[derive(Event)]` with `#[event(broadcast(private = "orders.{order_id}"))]`
//! broadcasts public fields automatically. Use `#[event(broadcast)]` and implement
//! [`Broadcast`] when channels or the public payload need application logic.
//!
//! # Delivery
//!
//! Broadcast preparation and queueing run before the event's listeners, and an error in either
//! stops the dispatch. Inside a database transaction, they wait for the commit, after the
//! event's `at_dispatch` listeners. A later listener failure doesn't undo a delivery job the
//! queue already accepted. The dispatcher evaluates the event's condition, channels, name, and
//! payload once, and stores them in the delivery job, so every attempt publishes the same values.
//! Credentials come from the worker's configuration. Delivery jobs allow three attempts, with
//! one-second and five-second backoffs, and store the payload in queue storage. The `sync` queue
//! connection publishes in the dispatching process. The `log` and `discard` connections follow
//! the same queue and transaction rules, and issue no subscription grants.
//!
//! With `dispatch_background`, Laravel Rust reports broadcast errors rather than returning them,
//! and a background event isn't durable until its delivery job reaches the queue. A process
//! failure between a database commit and queue submission can lose a broadcast. If a request
//! times out after Reverb accepts it, a retry can deliver the event twice. Publishing to more than
//! 100 channels uses several requests, so a failed later request leaves earlier channels
//! delivered. Concurrent workers can deliver events out of order, so include a revision in the
//! payload when subscribers need to reject stale updates.
//!
//! Channel names allow ASCII letters, digits, and `_ - = @ , . ;`, and the full name, prefix
//! included, may be up to 200 bytes. Event names may be up to 200 bytes and can't start with the
//! reserved `pusher:` prefix. A placeholder in `#[event(broadcast(..))]` names a field, formats it
//! with `Display`, and may name a private field. Broadcast events are structs with named fields,
//! or unit structs, without generic parameters.

mod anonymous;
mod channels;
mod fake;
mod reverb;

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::fmt;
use std::future::IntoFuture;
use std::panic::Location;
use std::sync::LazyLock;
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::Result;
use crate::config::broadcasting::ConnectionConfig;
use crate::context::Context;
use crate::queue::{Attempt, Job, JobOptions};

pub use anonymous::{PendingChannel, PendingSend, presence, private, public};
pub use channels::{ChannelHandler, Channels, Member};
pub(crate) use fake::Fakes;
pub use fake::{BroadcastFake, Broadcasted, fake};
#[doc(hidden)]
pub use serde_json as __serde_json;

/// How `#[event(broadcast(..))]` fills a channel placeholder: a model by its route key, so a
/// channel callback binds it back, and any other field by its `Display`. Chosen by autoref
/// specialization.
///
/// An `Option` has no `Display`, so it can't fill a placeholder, rather than filling it with an
/// empty segment:
///
/// ```compile_fail
/// use laravel::event::Event;
///
/// #[derive(Event)]
/// #[event(broadcast(private = "users.{user_id}"))]
/// struct Invited {
///     user_id: Option<i64>,
/// }
/// ```
#[doc(hidden)]
pub mod __placeholder {
    use std::fmt::Display;

    use crate::routing::RouteModel;
    use crate::url::RouteParam;

    #[derive(Debug)]
    pub struct Part<'a, T: ?Sized>(pub &'a T);

    pub trait RoutePart {
        fn part(&self) -> String;
    }

    impl<T: RouteModel + RouteParam> RoutePart for &Part<'_, T> {
        fn part(&self) -> String {
            self.0.to_route_param()
        }
    }

    pub trait DisplayPart {
        fn part(&self) -> String;
    }

    impl<T: Display + ?Sized> DisplayPart for Part<'_, T> {
        fn part(&self) -> String {
            self.0.to_string()
        }
    }
}

/// A destination for a broadcast. Constructors take the logical name, without a
/// `private-` or `presence-` prefix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Channel {
    kind: ChannelKind,
    name: String,
}

/// Who may subscribe to a [`Channel`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChannelKind {
    /// Anyone may subscribe.
    Public,
    /// Subscriptions require authorization.
    Private,
    /// Subscriptions require authorization, and subscribers see who else is subscribed.
    Presence,
}

impl ChannelKind {
    fn prefix(self) -> &'static str {
        match self {
            Self::Public => "",
            Self::Private => "private-",
            Self::Presence => "presence-",
        }
    }
}

impl Channel {
    /// A channel anyone may subscribe to.
    ///
    /// # Errors
    ///
    /// Fails for an empty name, an invalid character, or a wire name longer than 200 bytes.
    pub fn public(name: impl Into<String>) -> Result<Self> {
        Self::new(ChannelKind::Public, name.into())
    }

    /// A channel whose subscriptions require authorization.
    ///
    /// # Errors
    ///
    /// Fails for an empty name, an invalid character, or a wire name longer than 200 bytes.
    pub fn private(name: impl Into<String>) -> Result<Self> {
        Self::new(ChannelKind::Private, name.into())
    }

    /// A channel that shares member information with authorized subscribers.
    ///
    /// # Errors
    ///
    /// Fails for an empty name, an invalid character, or a wire name longer than 200 bytes.
    pub fn presence(name: impl Into<String>) -> Result<Self> {
        Self::new(ChannelKind::Presence, name.into())
    }

    fn new(kind: ChannelKind, name: String) -> Result<Self> {
        let prefix = kind.prefix();
        if name.is_empty()
            || prefix.len() + name.len() > 200
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"_-=@,.;".contains(&byte))
        {
            return Err(crate::abort_with(
                500,
                format!(
                    "the broadcast channel `{prefix}{}` must contain ASCII letters, digits, or _ - = @ , . ;, up to 200 bytes including its prefix",
                    name.escape_debug()
                ),
            ));
        }
        Ok(Self { kind, name })
    }

    /// Who may subscribe to the channel.
    pub fn kind(&self) -> ChannelKind {
        self.kind
    }

    /// The logical name, without a private or presence prefix.
    pub fn name(&self) -> &str {
        &self.name
    }

    fn into_wire_name(self) -> String {
        format!("{}{}", self.kind.prefix(), self.name)
    }
}

/// An event's destinations and browser-visible payload.
///
/// The event derive supplies the default name and public-field payload separately,
/// so an implementation only needs [`broadcast_on`](Self::broadcast_on).
/// Methods run once when the event executes, not on each delivery attempt.
///
/// ```
/// use laravel::broadcast::{Broadcast, Channel};
/// use laravel::event::Event;
///
/// #[derive(Event)]
/// #[event(broadcast)]
/// struct OrderShipped { pub order_id: u64 }
///
/// impl Broadcast for OrderShipped {
///     fn broadcast_on(&self) -> laravel::Result<Vec<Channel>> {
///         Ok(vec![Channel::private(format!("orders.{}", self.order_id))?])
///     }
/// }
/// ```
#[diagnostic::on_unimplemented(
    message = "`{Self}` isn't a broadcast event",
    note = "implement `Broadcast` for it, or list its channels in the attribute, as in \
            `#[event(broadcast(private = \"..\"))]`"
)]
pub trait Broadcast: __Event {
    /// Channels to publish to. An empty list skips delivery.
    ///
    /// # Errors
    ///
    /// Returns failures constructing the destinations.
    fn broadcast_on(&self) -> Result<Vec<Channel>>;

    /// The exact wire event name. Defaults to the derive's `name`, or else the struct name
    /// without its module path.
    fn broadcast_as(&self) -> &str {
        Self::__NAME
    }

    /// The public JSON object. Defaults to the derive's unrestricted `pub` fields.
    ///
    /// # Errors
    ///
    /// Returns serialization failures. A non-object payload fails dispatch.
    fn broadcast_with(&self) -> Result<Value> {
        self.__payload()
    }

    /// New values for [live](crate::inertia::on) Inertia props, by prop name, as a JSON
    /// object. Pages write them without reloading the props. Defaults to none.
    ///
    /// The values must be ready to serialize, not lazy or deferred props. The client reads a
    /// dotted key, such as `order.status`, as a nested prop. Props that don't listen for the
    /// event ignore its values, and a listening prop that the event carries no value for
    /// reloads as usual.
    ///
    /// Every subscriber receives these values, so return only what each of them may see.
    ///
    /// # Errors
    ///
    /// Returns serialization failures. A non-object value fails dispatch.
    #[cfg(feature = "inertia")]
    fn broadcast_props(&self) -> Result<Value> {
        Ok(Value::Object(serde_json::Map::new()))
    }

    /// Whether to broadcast this dispatch. Local listeners still run when this is false.
    fn broadcast_when(&self) -> bool {
        true
    }
}

#[doc(hidden)]
pub trait __Event: Send + Sync + 'static {
    const __NAME: &'static str;
    fn __payload(&self) -> Result<Value>;
}

/// Dispatch an event, with optional socket exclusion and broadcast connection overrides.
///
/// Await the returned builder to run the same dispatcher as `event::dispatch`, including
/// local listeners. Dropping the builder does nothing.
///
/// ```no_run
/// use laravel::{broadcast, event::Event};
///
/// #[derive(Event)]
/// #[event(broadcast(private = "orders.{order_id}"))]
/// struct OrderShipped { pub order_id: u64 }
///
/// # async fn example() -> laravel::Result<()> {
/// broadcast::event(OrderShipped { order_id: 42 }).to_others().await?;
/// # Ok(()) }
/// ```
///
/// # Panics
///
/// Panics when awaited outside an application context.
#[track_caller]
pub fn event<E: Broadcast>(event: E) -> PendingBroadcast<E> {
    PendingBroadcast {
        event,
        exclude: Exclude::None,
        options: Options::default(),
        caller: Location::caller(),
    }
}

/// An event dispatch with broadcast-specific options, sent only when awaited.
#[must_use = "a broadcast event is dispatched only when awaited"]
pub struct PendingBroadcast<E> {
    event: E,
    exclude: Exclude,
    options: Options,
    caller: &'static Location<'static>,
}

impl<E> fmt::Debug for PendingBroadcast<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingBroadcast")
            .field("event", &std::any::type_name::<E>())
            .field("exclude", &self.exclude)
            .field("options", &self.options)
            .finish_non_exhaustive()
    }
}

impl<E: Broadcast> PendingBroadcast<E> {
    /// Exclude the request's `X-Socket-ID` connection. Without a header, nobody is excluded.
    /// A malformed header fails dispatch when awaited. This does not exclude the user's other sockets.
    pub fn to_others(mut self) -> Self {
        self.exclude = Exclude::Others;
        self
    }

    /// Exclude one explicit socket, including when dispatching outside HTTP.
    /// An ID without the form `digits.digits` fails dispatch when awaited.
    pub fn except_socket(mut self, socket: impl Into<String>) -> Self {
        self.exclude = Exclude::Socket(socket.into());
        self
    }

    /// Select a named broadcast connection, not a queue connection.
    pub fn via(mut self, connection: impl Into<String>) -> Self {
        self.options.connection = Some(connection.into());
        self
    }

    /// Select the queue connection for this event's delivery job.
    pub fn on_connection(mut self, connection: impl Into<String>) -> Self {
        self.options.queue_connection = Some(connection.into());
        self
    }

    /// Select the queue for this event's delivery job.
    pub fn on_queue(mut self, queue: impl Into<String>) -> Self {
        self.options.queue = Some(queue.into());
        self
    }
}

impl<E: Broadcast> IntoFuture for PendingBroadcast<E> {
    type Output = Result<()>;
    type IntoFuture = BoxFuture<'static, Self::Output>;

    fn into_future(mut self) -> Self::IntoFuture {
        Box::pin(async move {
            let context = Context::expect_for("laravel::broadcast::event()", self.caller);
            self.options.socket = self.exclude.resolve(&context)?;
            crate::event::dispatch_with(self.event, self.options).await
        })
    }
}

fn validate_socket(socket: &str) -> Result<()> {
    let valid = socket.len() <= 200
        && socket.split_once('.').is_some_and(|(left, right)| {
            !left.is_empty()
                && !right.is_empty()
                && left.bytes().all(|byte| byte.is_ascii_digit())
                && right.bytes().all(|byte| byte.is_ascii_digit())
        });
    if !valid {
        return Err(crate::abort_with(
            400,
            "A broadcast socket ID must have the form `digits.digits`.",
        ));
    }
    Ok(())
}

#[derive(Debug, Default)]
pub(crate) struct Options {
    connection: Option<String>,
    socket: Option<String>,
    queue_connection: Option<String>,
    queue: Option<String>,
}

/// The connection a broadcast leaves out.
#[derive(Debug)]
enum Exclude {
    None,
    /// The current request's `X-Socket-ID` connection.
    Others,
    Socket(String),
}

impl Exclude {
    /// The checked socket ID to leave out, reading the request's header for [`Exclude::Others`].
    fn resolve(self, context: &Context) -> Result<Option<String>> {
        let socket = match self {
            Self::None => None,
            Self::Others => context.broadcast_socket().map(str::to_owned),
            Self::Socket(socket) => Some(socket),
        };
        if let Some(socket) = &socket {
            validate_socket(socket)?;
        }

        Ok(socket)
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Message {
    pub(crate) name: String,
    pub(crate) channels: Vec<String>,
    pub(crate) data: String,
    pub(crate) socket: Option<String>,
}

impl Message {
    /// A message with a checked event name and an object payload, before a socket is excluded.
    fn new(name: String, channels: Vec<String>, payload: impl Serialize) -> Result<Self> {
        if name.is_empty() || name.len() > 200 || name.starts_with("pusher:") || name.chars().any(char::is_control) {
            return Err(crate::abort_with(
                500,
                format!(
                    "the broadcast event name `{}` must contain 1–200 bytes, no control characters, and can't start with `pusher:`",
                    name.escape_debug()
                ),
            ));
        }
        let payload = serde_json::to_value(payload)?;
        if !payload.is_object() {
            return Err(crate::abort_with(
                500,
                format!("a broadcast payload must be a JSON object, not `{payload}`"),
            ));
        }

        Ok(Self {
            name,
            channels,
            data: serde_json::to_string(&payload)?,
            socket: None,
        })
    }
}

#[derive(Serialize, Deserialize)]
struct Delivery {
    connection: String,
    message: Message,
}

crate::queue::__queueable::serde_queueable!(Delivery);

impl Job for Delivery {
    const NAME: &'static str = "laravel.broadcast.deliver.v1";

    fn options() -> JobOptions {
        JobOptions::new()
            .tries(3)
            .backoff([Duration::from_secs(1), Duration::from_secs(5)])
    }

    async fn handle(self, _: &Attempt) -> Result<()> {
        let config = crate::config();
        let connection = config
            .broadcasting
            .connection(&self.connection)
            .map_err(|error| crate::abort_with(500, error))?;

        publish(connection, &self.message).await
    }
}

inventory::submit! { crate::queue::__Registration::new::<Delivery>() }

async fn publish(connection: &ConnectionConfig, message: &Message) -> Result<()> {
    match connection {
        ConnectionConfig::Reverb(settings) => reverb::publish(settings, message).await,
        ConnectionConfig::Log => {
            tracing::info!(
                event = %message.name,
                channels = %message.channels.join(", "),
                payload = %message.data,
                socket_id = message.socket.as_deref(),
                "Broadcasting event"
            );
            Ok(())
        }
        ConnectionConfig::Discard => Ok(()),
    }
}

pub(crate) fn validate(config: &crate::config::Config) -> std::result::Result<(), String> {
    config.broadcasting.connection(&config.broadcasting.default)?;
    if let Some(connection) = &config.broadcasting.queue_connection
        && !config.queue.connections.contains_key(connection)
    {
        return Err(format!("broadcast queue connection `{connection}` isn't configured"));
    }
    Ok(())
}

#[doc(hidden)]
#[derive(Debug)]
pub struct __Registration {
    type_id: fn() -> TypeId,
    prepare: fn(&(dyn Any + Send + Sync)) -> Result<Option<Message>>,
    now: bool,
}

impl __Registration {
    #[doc(hidden)]
    pub const fn new<E: Broadcast>(now: bool) -> Self {
        Self {
            type_id: TypeId::of::<E>,
            prepare: prepare::<E>,
            now,
        }
    }
}

inventory::collect!(__Registration);

fn prepare<E: Broadcast>(event: &(dyn Any + Send + Sync)) -> Result<Option<Message>> {
    let event = event
        .downcast_ref::<E>()
        .expect("broadcast descriptor matches its event type");
    if !event.broadcast_when() {
        return Ok(None);
    }
    let channels = event.broadcast_on()?;
    if channels.is_empty() {
        return Ok(None);
    }
    let channels = channels.into_iter().map(Channel::into_wire_name).collect();

    let payload = event.broadcast_with()?;
    #[cfg(feature = "inertia")]
    let payload = match event.broadcast_props()? {
        Value::Object(props) if props.is_empty() => payload,
        props => ::inertia::broadcast_props(payload, props)?,
    };

    Message::new(event.broadcast_as().to_owned(), channels, payload).map(Some)
}

fn registration<E: 'static>() -> Option<&'static __Registration> {
    static REGISTRY: LazyLock<HashMap<TypeId, &'static __Registration>> = LazyLock::new(|| {
        inventory::iter::<__Registration>
            .into_iter()
            .map(|entry| ((entry.type_id)(), entry))
            .collect()
    });
    REGISTRY.get(&TypeId::of::<E>()).copied()
}

pub(crate) async fn dispatch<E: 'static>(event: &(dyn Any + Send + Sync), options: Options) -> Result<()> {
    let Some(registration) = registration::<E>() else {
        return Ok(());
    };
    let Some(message) = (registration.prepare)(event)? else {
        return Ok(());
    };
    deliver(message, options, registration.now, Some(TypeId::of::<E>())).await
}

// Erased so broadcasting's HTTP and Redis client types stay out of every dispatching future's type...
fn deliver(
    mut message: Message,
    options: Options,
    now: bool,
    event_type: Option<TypeId>,
) -> BoxFuture<'static, Result<()>> {
    Box::pin(async move {
        message.socket = options.socket;
        let context = Context::expect("broadcast dispatch");
        let config = &context.config().broadcasting;
        let name = options.connection.unwrap_or_else(|| config.default.clone());
        if let Some(recording) = context.broadcast_fakes().active() {
            let record = Broadcasted {
                name: message.name,
                channels: message.channels,
                payload: serde_json::from_str(&message.data)?,
                socket: message.socket,
                connection: name,
                queued: !now,
            };
            let record = move || async move {
                recording.record(event_type, record);
                Ok(())
            };
            if now {
                return record().await;
            }
            return crate::queue::delivery::record(record).await;
        }
        let connection = config
            .connection(&name)
            .map_err(|error| crate::abort_with(500, error))?;
        if now {
            return publish(connection, &message).await;
        }
        let mut dispatch = crate::queue::dispatch(Delivery {
            connection: name,
            message,
        });
        if let Some(connection) = options.queue_connection.or_else(|| config.queue_connection.clone()) {
            dispatch = dispatch.on_connection(connection);
        }
        if let Some(queue) = options.queue.or_else(|| config.queue.clone()) {
            dispatch = dispatch.on_queue(queue);
        }
        dispatch.await.map(drop)
    })
}
