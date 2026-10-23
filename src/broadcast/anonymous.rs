//! One-off messages that use broadcast delivery without dispatching an application event.

use std::future::Future;
use std::panic::Location;

use serde::Serialize;

use super::{Channel, Message, Options, deliver, encode_payload, validate_name, validate_socket};
use crate::Result;
use crate::context::Context;

/// Prepare a one-off broadcast to a public channel.
/// Invalid channel names fail when [`PendingChannel::send`] or [`PendingChannel::send_now`] is awaited.
#[track_caller]
pub fn public(name: impl Into<String>) -> PendingChannel {
    PendingChannel::new(Channel::public(name))
}

/// Prepare a one-off broadcast to a private channel, without the `private-` prefix.
/// Invalid channel names fail when [`PendingChannel::send`] or [`PendingChannel::send_now`] is awaited.
///
/// ```no_run
/// use laravel::broadcast;
/// use serde_json::json;
///
/// # async fn example() -> laravel::Result<()> {
/// broadcast::private("exports.42")
///     .to_others()
///     .send("export.progress", json!({"percent": 75}))
///     .await?;
/// # Ok(()) }
/// ```
#[track_caller]
pub fn private(name: impl Into<String>) -> PendingChannel {
    PendingChannel::new(Channel::private(name))
}

/// Prepare a one-off broadcast to a presence channel, without the `presence-` prefix.
/// Invalid channel names fail when [`PendingChannel::send`] or [`PendingChannel::send_now`] is awaited.
#[track_caller]
pub fn presence(name: impl Into<String>) -> PendingChannel {
    PendingChannel::new(Channel::presence(name))
}

/// A one-off channel message. Local event listeners and event fakes do not see it.
/// Dropping the builder or its unpolled send future does nothing.
#[must_use = "a channel broadcast is sent only when send or send_now is awaited"]
pub struct PendingChannel {
    channel: Result<Channel>,
    options: Options,
    others: bool,
    caller: &'static Location<'static>,
}

impl PendingChannel {
    #[track_caller]
    fn new(channel: Result<Channel>) -> Self {
        Self {
            channel,
            options: Options::default(),
            others: false,
            caller: Location::caller(),
        }
    }

    /// Exclude the request's `X-Socket-ID` connection when the send future is polled.
    /// Without a header, nobody is excluded. A malformed header fails the send.
    pub fn to_others(mut self) -> Self {
        self.others = true;
        self
    }

    /// Exclude one explicit socket, including outside HTTP requests.
    /// Overrides a previous call to `to_others`.
    ///
    /// # Errors
    ///
    /// Fails unless the ID has the form `digits.digits`.
    pub fn except_socket(mut self, socket: impl Into<String>) -> Result<Self> {
        let socket = socket.into();
        validate_socket(&socket)?;
        self.options.socket = Some(socket);
        self.others = false;
        Ok(self)
    }

    /// Select a broadcast connection, not a queue connection.
    pub fn via(mut self, connection: impl Into<String>) -> Self {
        self.options.connection = Some(connection.into());
        self
    }

    /// Select the queue connection for the delivery job.
    pub fn on_connection(mut self, connection: impl Into<String>) -> Self {
        self.options.queue_connection = Some(connection.into());
        self
    }

    /// Select the queue for the delivery job.
    pub fn on_queue(mut self, queue: impl Into<String>) -> Self {
        self.options.queue = Some(queue.into());
        self
    }

    /// Queue a message with an exact event name and an object-shaped serializable payload.
    /// The payload is serialized when polled, before transaction commit deferral.
    ///
    /// # Errors
    ///
    /// Returns invalid channel, event name, socket, payload, configuration, or delivery errors.
    ///
    /// # Panics
    ///
    /// Panics when polled outside an application context.
    pub fn send(
        self,
        name: impl Into<String>,
        payload: impl Serialize + Send,
    ) -> impl Future<Output = Result<()>> + Send {
        self.transmit(name.into(), payload, false)
    }

    /// Publish immediately, without queueing or waiting for a transaction to commit.
    /// Queue connection and queue overrides have no effect.
    ///
    /// # Errors
    ///
    /// Returns invalid channel, event name, socket, payload, configuration, or delivery errors.
    ///
    /// # Panics
    ///
    /// Panics when polled outside an application context.
    pub fn send_now(
        self,
        name: impl Into<String>,
        payload: impl Serialize + Send,
    ) -> impl Future<Output = Result<()>> + Send {
        self.transmit(name.into(), payload, true)
    }

    async fn transmit(mut self, name: String, payload: impl Serialize + Send, now: bool) -> Result<()> {
        let context = Context::expect_for("laravel::broadcast::send()", self.caller);
        let channel = self.channel?;
        self.options.resolve_socket(&context, self.others)?;
        validate_name(&name)?;
        let message = Message {
            name,
            channels: vec![channel.0],
            data: encode_payload(payload)?,
            socket: None,
        };
        deliver(message, self.options, now, None).await
    }
}
