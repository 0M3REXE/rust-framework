use std::future::IntoFuture;
use std::panic::Location;
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};

use super::fake::{Delivery, QueuedSms};
use super::{Message, PhoneNumber, Sender, SentSms, Sms, SmsManager};
use crate::context::Context;
use crate::queue::{Attempt, Delay, Job, JobOptions, Placement};
use crate::{Error, Result};

/// A text message's recipient and sender, waiting for a message to send. Start one with
/// [`sms::to`](super::to) or [`sms::sender`](super::sender).
#[must_use = "a text message is sent only by `send` or `queue`"]
#[derive(Debug)]
pub struct PendingSms {
    sender: Option<String>,
    to: Option<PhoneNumber>,
}

impl PendingSms {
    pub(super) const fn new() -> Self {
        Self { sender: None, to: None }
    }

    /// Send to this number. A message has one recipient, so this replaces any number set before.
    pub fn to(mut self, number: impl Into<PhoneNumber>) -> Self {
        self.to = Some(number.into());
        self
    }

    /// Send through this named sender, rather than the default one.
    pub fn sender(mut self, name: impl Into<String>) -> Self {
        self.sender = Some(name.into());
        self
    }

    /// Send the message now, and wait for the provider to accept it. Await the result.
    ///
    /// ```no_run
    /// use laravel::sms;
    ///
    /// # async fn example() -> laravel::Result<()> {
    /// let sent = sms::to("+15555550123").send("Your sign-in code is 913642").await?;
    /// let provider_id = sent.id();
    /// # Ok(()) }
    /// ```
    ///
    /// Awaiting checks the message, then calls the sender. The send doesn't wait for a database
    /// transaction to commit. Dropping it unawaited sends nothing.
    #[track_caller]
    pub fn send(self, message: impl Into<Message>) -> PendingSend {
        PendingSend {
            sms: self,
            message: message.into(),
            caller: Location::caller(),
        }
    }

    /// Send the message from a queue worker, which retries it when the provider fails. Await
    /// the result.
    ///
    /// ```no_run
    /// use laravel::sms;
    /// use laravel::time::ToSpan;
    ///
    /// # async fn example() -> laravel::Result<()> {
    /// sms::to("+15555550123")
    ///     .queue("Your order shipped.")
    ///     .delay(5.minutes())
    ///     .on_queue("sms")
    ///     .await?;
    /// # Ok(()) }
    /// ```
    ///
    /// Awaiting checks the message and dispatches a delivery job holding it, encrypted with the
    /// application key. Like other jobs, the delivery job waits for the current database
    /// transaction to commit. It allows three attempts, ten seconds and then a minute apart.
    #[track_caller]
    pub fn queue(self, message: impl Into<Message>) -> PendingQueue {
        PendingQueue {
            sms: self,
            message: message.into(),
            placement: Placement::default(),
            caller: Location::caller(),
        }
    }
}

/// A text message on its way to a sender, sent when awaited. See [`PendingSms::send`].
#[must_use = "a text message is sent only when awaited"]
#[derive(Debug)]
pub struct PendingSend {
    sms: PendingSms,
    message: Message,
    caller: &'static Location<'static>,
}

impl IntoFuture for PendingSend {
    type Output = Result<SentSms>;
    type IntoFuture = BoxFuture<'static, Self::Output>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(async move {
            let context = Context::expect_for("laravel::sms::send()", self.caller);
            let manager = SmsManager::of(&context);
            let name = self.sms.sender.unwrap_or_else(|| manager.default.clone());
            let sender = manager.sender(&name)?;
            let sms = self.message.render(self.sms.to, context.config().sms.from.as_deref())?;

            send_checked(&manager, &sender, sms).await
        })
    }
}

/// A text message on its way to the queue, dispatched when awaited. See [`PendingSms::queue`].
#[must_use = "a text message is queued only when awaited"]
#[derive(Debug)]
pub struct PendingQueue {
    sms: PendingSms,
    message: Message,
    placement: Placement,
    caller: &'static Location<'static>,
}

impl PendingQueue {
    /// Dispatch the delivery job to this queue connection, rather than `SMS_QUEUE_CONNECTION`.
    pub fn on_connection(mut self, connection: impl Into<String>) -> Self {
        self.placement.connection = Some(connection.into());
        self
    }

    /// Dispatch the delivery job to this queue, rather than `SMS_QUEUE`.
    pub fn on_queue(mut self, queue: impl Into<String>) -> Self {
        self.placement.queue = Some(queue.into());
        self
    }

    /// Wait before sending: a span or duration, or a timestamp to wait until.
    pub fn delay(mut self, delay: impl Into<Delay>) -> Self {
        self.placement.delay = Some(delay.into());
        self
    }
}

impl IntoFuture for PendingQueue {
    type Output = Result<()>;
    type IntoFuture = BoxFuture<'static, Self::Output>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(async move {
            let context = Context::expect_for("laravel::sms::queue()", self.caller);
            let manager = SmsManager::of(&context);
            let sender = self.sms.sender.unwrap_or_else(|| manager.default.clone());
            manager.sender(&sender)?;
            let config = &context.config().sms;
            let sms = self.message.render(self.sms.to, config.from.as_deref())?;

            queue_checked(&context, &manager, sender, sms, &self.placement).await
        })
    }
}

impl Sms {
    /// Send the message through the default sender, now.
    pub(crate) async fn send(self, context: &Context) -> Result<()> {
        let manager = SmsManager::of(context);
        let sender = manager.sender(&manager.default)?;

        send_checked(&manager, &sender, self).await.map(drop)
    }

    /// Queue the message for the default sender.
    pub(crate) async fn queue(self, context: &Context, placement: &Placement) -> Result<()> {
        let manager = SmsManager::of(context);
        manager.sender(&manager.default)?;
        let sender = manager.default.clone();

        queue_checked(context, &manager, sender, self, placement).await
    }
}

/// Send a checked message through the sender, or record it in the active fake.
async fn send_checked(manager: &SmsManager, sender: &Sender, sms: Sms) -> Result<SentSms> {
    if let Some(recording) = manager.fakes.active() {
        recording.record(sender.name.to_string(), Delivery::Sent(sms));
        return Ok(SentSms::default());
    }

    sender.deliver(&sms).await
}

/// Dispatch a delivery job for a checked message, or record it in the active fake once the
/// current transaction commits.
async fn queue_checked(
    context: &Context,
    manager: &SmsManager,
    sender: String,
    sms: Sms,
    placement: &Placement,
) -> Result<()> {
    let (connection, queue) = queue_placement(context, placement)?;

    if let Some(recording) = manager.fakes.active() {
        let delay = placement.delay.map_or(Duration::ZERO, |delay| delay.remaining());
        let record = move || async move {
            recording.record(sender, Delivery::Queued(QueuedSms::new(sms, connection, queue, delay)));
            Ok(())
        };
        #[cfg(feature = "database")]
        return crate::db::after_commit(record).await;
        #[cfg(not(feature = "database"))]
        return record().await;
    }

    let job = Deliver {
        sender,
        sms: sms.encrypt()?,
    };
    let mut dispatch = crate::queue::dispatch(job).on_connection(connection).on_queue(queue);
    if let Some(delay) = placement.delay {
        dispatch = dispatch.delay(delay);
    }

    dispatch.await.map(drop)
}

/// The connection and queue, after `SMS_QUEUE_CONNECTION`, `SMS_QUEUE`, and the queue defaults
/// apply.
pub(crate) fn queue_placement(context: &Context, placement: &Placement) -> Result<(String, String)> {
    let config = &context.config().sms;

    placement.resolve(
        context.services(),
        config.queue_connection.as_deref(),
        config.queue.as_deref(),
    )
}

/// The queued job that sends an encrypted text message through a named sender.
#[derive(Serialize, Deserialize)]
struct Deliver {
    sender: String,
    sms: String,
}

impl Job for Deliver {
    const NAME: &'static str = "laravel.sms.deliver.v1";

    fn options() -> JobOptions {
        JobOptions::new()
            .tries(3)
            .backoff([Duration::from_secs(10), Duration::from_secs(60)])
    }

    async fn handle(self, attempt: &Attempt) -> Result<()> {
        let sms = Sms::decrypt(&self.sms)?;
        let manager = SmsManager::of(&Context::expect("laravel::sms delivery"));

        match manager.sender(&self.sender)?.deliver(&sms).await {
            Ok(_) => Ok(()),
            Err(error) if rejected(&error) => {
                attempt.fail(error);
                Ok(())
            }
            Err(error) => Err(error),
        }
    }
}

inventory::submit! { crate::queue::__Registration::new::<Deliver>() }

/// Whether the provider refused the message in a way that retrying can't change...
fn rejected(error: &Error) -> bool {
    error.chain().any(|source| {
        source
            .downcast_ref::<crate::http::client::Error>()
            .and_then(crate::http::client::Error::response)
            .is_some_and(|response| match response.status().as_u16() {
                409 => !in_progress(response),
                status => crate::mail::permanent(status),
            })
    })
}

/// Whether a 409 from Telnyx says a request with the same idempotency key is still running,
/// which a retry can wait out, rather than a messaging profile that can't send...
fn in_progress(response: &crate::http::client::Response) -> bool {
    response.json::<serde_json::Value>().is_ok_and(|body| {
        body["errors"]
            .as_array()
            .is_some_and(|errors| errors.iter().any(|error| error["code"] == "10036"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Env;
    use crate::config::sms::Telnyx;
    use crate::crypt::{Cipher, Encrypter};
    use crate::http::client;

    fn app() -> crate::Application {
        crate::Application::configure()
            .replace_env(Env::default())
            .with_config(|config, _| {
                config.app.key = Some(Encrypter::generate_key(Cipher::Aes256Cbc));
                config.sms.add_sender("telnyx", Telnyx::new("KEY_TEST"));
                config.sms.default = "telnyx".into();
                config.sms.from = Some("+15555550100".into());
            })
            .create()
    }

    #[tokio::test]
    async fn queued_messages_are_encrypted_in_the_job_payload() {
        app()
            .scope(async || {
                let queue = crate::queue::fake();

                super::super::to("+15555550123")
                    .queue("Your sign-in code is 913642")
                    .on_queue("sms")
                    .await
                    .unwrap();

                let pushed = queue.pushed::<Deliver>();
                assert_eq!((pushed.len(), pushed[0].queue()), (1, "sms"));
                let job = pushed[0].job();
                assert!(!serde_json::to_string(job).unwrap().contains("913642"));
                let sms = Sms::decrypt(&job.sms).unwrap();
                assert_eq!(
                    (job.sender.as_str(), sms.to().as_str(), sms.text()),
                    ("telnyx", "+15555550123", "Your sign-in code is 913642")
                );
            })
            .await;
    }

    #[tokio::test]
    async fn only_permanent_provider_rejections_skip_retries() {
        app()
            .scope(async || {
                let error = |code: &str| serde_json::json!({ "errors": [{ "code": code, "title": "Conflict" }] });
                for (status, body, permanent) in [
                    (422, error("40002"), true),
                    (401, error("10009"), true),
                    (409, error("40321"), true),
                    (409, error("10036"), false),
                    (429, error("10011"), false),
                    (503, error("10016"), false),
                ] {
                    let _http = client::fake().with("api.telnyx.com/*", client::response().status(status).json(body));

                    let error = super::super::to("+15555550123").send("Hi").await.unwrap_err();

                    assert_eq!(rejected(&error), permanent, "HTTP {status}");
                }

                let _http = client::fake().with("api.telnyx.com/*", client::failed_connection());
                let error = super::super::to("+15555550123").send("Hi").await.unwrap_err();
                assert!(!rejected(&error));
            })
            .await;
    }
}
