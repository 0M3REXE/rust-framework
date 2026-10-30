use std::future::IntoFuture;
use std::panic::Location;
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};

use super::fake::{Delivery, Fakes, QueuedSms};
use super::{Message, PhoneNumber, SentSms, Sms};
use crate::context::Context;
use crate::queue::{Attempt, Job, JobOptions, Placement};
use crate::time::Moment;
use crate::{Error, Result};

/// A text message's recipient and sender, waiting for a message to send. Start one with
/// [`sms::to`](super::to).
#[must_use = "a text message is sent only by `send` or `queue`"]
#[derive(Debug)]
pub struct PendingSms {
    to: PhoneNumber,
    sender: Option<String>,
}

impl PendingSms {
    pub(super) const fn new(to: PhoneNumber) -> Self {
        Self { to, sender: None }
    }

    /// Send through this named sender, rather than the default one.
    ///
    /// ```no_run
    /// use laravel::sms;
    ///
    /// # async fn example() -> laravel::Result<()> {
    /// sms::to("+15555550123").sender("alerts").send("The deploy finished.").await?;
    /// # Ok(()) }
    /// ```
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

            self.sms.render(&context, self.message)?.send(&context).await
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
    pub fn delay(mut self, delay: impl Into<Moment>) -> Self {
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

            self.sms
                .render(&context, self.message)?
                .queue(&context, &self.placement)
                .await
        })
    }
}

impl PendingSms {
    /// Check the message for this recipient and sender.
    pub(crate) fn render(self, context: &Context, message: Message) -> Result<Rendered> {
        let config = &context.config().sms;
        let sender = self.sender.unwrap_or_else(|| config.default.clone());
        config.sender(&sender)?;

        Ok(Rendered {
            sms: message.render(&self.to, config.from.as_deref())?,
            sender,
        })
    }
}

/// A checked text message and the name of the sender that sends it.
#[derive(Debug)]
pub struct Rendered {
    sender: String,
    pub(crate) sms: Sms,
}

impl Rendered {
    /// Send the message through its sender now, or record it in the active fake.
    pub(crate) async fn send(self, context: &Context) -> Result<SentSms> {
        if let Some(recording) = Fakes::of(context).active() {
            recording.record(self.sender, Delivery::Sent(self.sms));
            return Ok(SentSms::default());
        }
        let sender = context.config().sms.sender(&self.sender)?;

        super::deliver(&self.sender, sender, &self.sms).await
    }

    /// Dispatch a delivery job for the message, or record it in the active fake once the current
    /// transaction commits.
    pub(crate) async fn queue(self, context: &Context, placement: &Placement) -> Result<()> {
        let (connection, queue) = queue_placement(context, placement)?;

        if let Some(recording) = Fakes::of(context).active() {
            let delay = placement.delay.map_or(Duration::ZERO, |delay| delay.remaining());
            let record = move || async move {
                let queued = QueuedSms::new(self.sms, connection, queue, delay);
                recording.record(self.sender, Delivery::Queued(queued));
                Ok(())
            };
            #[cfg(feature = "database")]
            return crate::db::after_commit(record).await;
            #[cfg(not(feature = "database"))]
            return record().await;
        }

        let job = Deliver {
            sender: self.sender,
            sms: self.sms.encrypt()?,
        };
        let mut dispatch = crate::queue::dispatch(job).on_connection(connection).on_queue(queue);
        if let Some(delay) = placement.delay {
            dispatch = dispatch.delay(delay);
        }

        dispatch.await.map(drop)
    }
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
        let config = crate::config();
        let sender = config.sms.sender(&self.sender)?;

        match super::deliver(&self.sender, sender, &sms).await {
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
                status => crate::http::client::is_permanent_status(status),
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
