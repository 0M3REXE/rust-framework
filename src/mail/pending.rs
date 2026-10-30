use std::any::type_name;
use std::fmt;
use std::future::IntoFuture;
use std::panic::Location;
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};

use super::fake::{Delivery, Kind, QueuedEmail};
use super::message::Envelope;
use super::transport::Mailer;
use super::{Address, Email, MailManager, Mailable, Recipients, SentMessage};
use crate::context::Context;
use crate::foundation::Background;
use crate::foundation::logging::MAIL_TARGET;
use crate::queue::{Attempt, Delay, Job, JobOptions, Placement};
use crate::{Error, Result};

/// An email's recipients and mailer, waiting for a mailable to send. Start one with
/// [`mail::to`](super::to) or [`mail::mailer`](super::mailer).
#[must_use = "an email is sent only by `send`, `queue`, or `send_background`"]
pub struct PendingMail {
    mailer: Option<String>,
    envelope: Envelope,
}

impl PendingMail {
    pub(super) fn new() -> Self {
        Self {
            mailer: None,
            envelope: Envelope::default(),
        }
    }

    /// Add recipients.
    pub fn to(mut self, recipients: impl Recipients) -> Self {
        self.envelope.to.extend(recipients.into_addresses());
        self
    }

    /// Add carbon copy recipients.
    pub fn cc(mut self, recipients: impl Recipients) -> Self {
        self.envelope.cc.extend(recipients.into_addresses());
        self
    }

    /// Add blind carbon copy recipients.
    pub fn bcc(mut self, recipients: impl Recipients) -> Self {
        self.envelope.bcc.extend(recipients.into_addresses());
        self
    }

    /// Send through this named mailer, rather than the default one.
    pub fn mailer(mut self, name: impl Into<String>) -> Self {
        self.mailer = Some(name.into());
        self
    }

    /// Send the mailable now, and wait for the provider to accept it. Await the result.
    ///
    /// ```no_run
    /// use laravel::mail::{self, Message};
    ///
    /// # async fn example() -> laravel::Result<()> {
    /// let sent = mail::to("taylor@laravel.com").send(Message::new().text("Hi")).await?;
    /// let provider_id = sent.id();
    /// # Ok(()) }
    /// ```
    ///
    /// Awaiting builds and renders the mailable, then calls the transport. The send doesn't wait
    /// for a database transaction to commit. Dropping it unawaited sends nothing.
    #[track_caller]
    pub fn send<M: Mailable>(self, mailable: M) -> PendingSend<M> {
        PendingSend {
            mail: self,
            mailable,
            caller: Location::caller(),
        }
    }

    /// Send the mailable from a queue worker, which retries it when the provider fails. Await
    /// the result.
    ///
    /// ```no_run
    /// use laravel::mail::{self, Message};
    /// use laravel::time::ToSpan;
    ///
    /// # async fn example() -> laravel::Result<()> {
    /// mail::to("taylor@laravel.com")
    ///     .queue(Message::new().text("Hi"))
    ///     .delay(10.minutes())
    ///     .on_queue("mail")
    ///     .await?;
    /// # Ok(()) }
    /// ```
    ///
    /// Awaiting renders the email and dispatches a delivery job holding it, encrypted with the
    /// application key. Like other jobs, the delivery job waits for the current database
    /// transaction to commit. It allows three attempts, ten seconds and then a minute apart.
    #[track_caller]
    pub fn queue<M: Mailable>(self, mailable: M) -> PendingQueue<M> {
        PendingQueue {
            mail: self,
            mailable,
            placement: Placement::default(),
            caller: Location::caller(),
        }
    }

    /// Send the mailable without waiting for the provider, as managed background work.
    ///
    /// ```no_run
    /// use laravel::mail::{self, Message};
    ///
    /// # fn example() -> laravel::Result<()> {
    /// mail::to("taylor@laravel.com").send_background(Message::new().text("Hi"))?;
    /// # Ok(()) }
    /// ```
    ///
    /// The mailable is built and rendered before this returns. The transport then runs in the
    /// background with the caller's context and tracing span, and the application's exception
    /// handler reports its errors. Inside a database transaction, sending waits for the commit,
    /// and a rollback discards it. Shutdown waits for background sends up to its deadline. A
    /// background send isn't retried, so use [`queue`](Self::queue) for email that must arrive.
    ///
    /// # Errors
    ///
    /// Fails when the mailable can't be built or rendered, the mailer isn't defined, there's no
    /// Tokio runtime, or the application is shutting down.
    ///
    /// # Panics
    ///
    /// Panics outside an application context.
    #[track_caller]
    pub fn send_background<M: Mailable>(self, mailable: M) -> Result<()> {
        let context = Context::expect_for("laravel::mail::send_background()", Location::caller());
        let manager = MailManager::of(&context);
        let name = self.mailer.unwrap_or_else(|| manager.default.clone());
        let mailer = manager.mailer(&name)?.clone();
        let email = prepare(&context, mailable, self.envelope)?;

        let start = move |admission: fn(&Context) -> Option<Background>| -> Result<()> {
            let runtime = tokio::runtime::Handle::try_current()
                .map_err(|error| Error::msg(500, format!("background mail requires a Tokio runtime: {error}")))?;
            let work = admission(&context).ok_or_else(|| {
                Error::msg(
                    503,
                    "background mail can't start while the application is shutting down",
                )
            })?;
            if let Some(recording) = manager.fakes.active() {
                recording.record(Kind::of::<M>(), name, Delivery::Sent(email));
                return Ok(());
            }

            crate::task::run_background(
                context,
                &runtime,
                work,
                async move { mailer.deliver(email).await.map(drop) },
            );
            Ok(())
        };

        #[cfg(feature = "database")]
        if let Some(frame) = crate::db::callbacks::current() {
            return crate::db::callbacks::defer_sync(frame, move || start(Context::committed_work));
        }
        start(Context::background)
    }
}

impl fmt::Debug for PendingMail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingMail")
            .field("mailer", &self.mailer)
            .field("envelope", &self.envelope)
            .finish()
    }
}

/// A mailable on its way to a transport, sent when awaited. See [`PendingMail::send`].
#[must_use = "an email is sent only when awaited"]
pub struct PendingSend<M> {
    mail: PendingMail,
    mailable: M,
    caller: &'static Location<'static>,
}

impl<M> fmt::Debug for PendingSend<M> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingSend")
            .field("mail", &self.mail)
            .field("mailable", &type_name::<M>())
            .finish()
    }
}

impl<M: Mailable> IntoFuture for PendingSend<M> {
    type Output = Result<SentMessage>;
    type IntoFuture = BoxFuture<'static, Self::Output>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(async move {
            let context = Context::expect_for("laravel::mail::send()", self.caller);
            let manager = MailManager::of(&context);
            let name = self.mail.mailer.unwrap_or_else(|| manager.default.clone());
            let mailer = manager.mailer(&name)?;
            let email = prepare(&context, self.mailable, self.mail.envelope)?;

            send_rendered(&manager, &mailer, Kind::of::<M>(), email).await
        })
    }
}

/// A mailable on its way to the queue, dispatched when awaited. See [`PendingMail::queue`].
#[must_use = "an email is queued only when awaited"]
pub struct PendingQueue<M> {
    mail: PendingMail,
    mailable: M,
    placement: Placement,
    caller: &'static Location<'static>,
}

impl<M> PendingQueue<M> {
    /// Dispatch the delivery job to this queue connection, rather than `MAIL_QUEUE_CONNECTION`.
    pub fn on_connection(mut self, connection: impl Into<String>) -> Self {
        self.placement.connection = Some(connection.into());
        self
    }

    /// Dispatch the delivery job to this queue, rather than `MAIL_QUEUE`.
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

impl<M> fmt::Debug for PendingQueue<M> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingQueue")
            .field("mail", &self.mail)
            .field("mailable", &type_name::<M>())
            .field("placement", &self.placement)
            .finish()
    }
}

impl<M: Mailable> IntoFuture for PendingQueue<M> {
    type Output = Result<()>;
    type IntoFuture = BoxFuture<'static, Self::Output>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(async move {
            let context = Context::expect_for("laravel::mail::queue()", self.caller);
            let manager = MailManager::of(&context);
            let mailer = self.mail.mailer.unwrap_or_else(|| manager.default.clone());
            manager.mailer(&mailer)?;
            let email = prepare(&context, self.mailable, self.mail.envelope)?;
            let (connection, queue) = queue_placement(&context, &self.placement)?;

            queue_rendered(
                &manager,
                mailer,
                Kind::of::<M>(),
                email,
                connection,
                queue,
                self.placement.delay,
            )
            .await
        })
    }
}

/// An email rendered for one recipient, waiting to go through the default mailer. A
/// notification's mail channel renders one for each notifiable.
#[derive(Debug)]
pub struct Rendered {
    pub(crate) email: Email,
    kind: Kind,
}

impl Rendered {
    /// Render the mailable with this address added to its recipients.
    pub(crate) fn new<M: Mailable>(context: &Context, mailable: M, to: Address) -> Result<Self> {
        let envelope = Envelope {
            to: vec![to],
            ..Envelope::default()
        };

        Ok(Self {
            email: prepare(context, mailable, envelope)?,
            kind: Kind::of::<M>(),
        })
    }

    /// Send the email through the default mailer, now.
    pub(crate) async fn send(self, context: &Context) -> Result<()> {
        let manager = MailManager::of(context);
        let mailer = manager.mailer(&manager.default)?;

        send_rendered(&manager, &mailer, self.kind, self.email).await.map(drop)
    }

    /// Queue the email for the default mailer.
    pub(crate) async fn queue(self, context: &Context, placement: &Placement) -> Result<()> {
        let manager = MailManager::of(context);
        manager.mailer(&manager.default)?;
        let (connection, queue) = queue_placement(context, placement)?;
        let mailer = manager.default.clone();

        queue_rendered(
            &manager,
            mailer,
            self.kind,
            self.email,
            connection,
            queue,
            placement.delay,
        )
        .await
    }
}

/// The connection and queue, after `MAIL_QUEUE_CONNECTION`, `MAIL_QUEUE`, and the queue defaults
/// apply.
pub(crate) fn queue_placement(context: &Context, placement: &Placement) -> Result<(String, String)> {
    let config = &context.config().mail;

    placement.resolve(
        context.services(),
        config.queue_connection.as_deref(),
        config.queue.as_deref(),
    )
}

/// Send a rendered email through the mailer, or record it in the active fake.
async fn send_rendered(manager: &MailManager, mailer: &Mailer, kind: Kind, email: Email) -> Result<SentMessage> {
    if let Some(recording) = manager.fakes.active() {
        recording.record(kind, mailer.name.to_string(), Delivery::Sent(email));
        return Ok(SentMessage::default());
    }

    mailer.deliver(email).await
}

/// Dispatch a delivery job for a rendered email, or record it in the active fake once the current
/// transaction commits.
async fn queue_rendered(
    manager: &MailManager,
    mailer: String,
    kind: Kind,
    email: Email,
    connection: String,
    queue: String,
    delay: Option<Delay>,
) -> Result<()> {
    if let Some(recording) = manager.fakes.active() {
        let delay = delay.map_or(Duration::ZERO, |delay| delay.remaining());
        let record = move || async move {
            let queued = QueuedEmail::new(email, connection, queue, delay);
            recording.record(kind, mailer, Delivery::Queued(queued));
            Ok(())
        };
        #[cfg(feature = "database")]
        return crate::db::after_commit(record).await;
        #[cfg(not(feature = "database"))]
        return record().await;
    }

    let job = Deliver {
        mailer,
        email: email.encrypt()?,
    };
    let mut dispatch = crate::queue::dispatch(job).on_connection(connection).on_queue(queue);
    if let Some(delay) = delay {
        dispatch = dispatch.delay(delay);
    }

    dispatch.await.map(drop)
}

/// Build and render a mailable for sending, which needs at least one recipient...
fn prepare<M: Mailable>(context: &Context, mailable: M, envelope: Envelope) -> Result<Email> {
    let email = render(context, mailable, envelope)?;
    if email.recipient_count() == 0 {
        return Err(Error::msg(500, "the email has no recipients"));
    }

    Ok(email)
}

/// Build and render a mailable in a `mail.render` span...
pub(super) fn render<M: Mailable>(context: &Context, mailable: M, envelope: Envelope) -> Result<Email> {
    let id = crate::queue::time_ordered_uuid()?.to_string();
    let span = tracing::debug_span!(
        target: MAIL_TARGET,
        "mail",
        otel.name = "mail.render",
        otel.status_code = tracing::field::Empty,
        mail.mailable = type_name::<M>(),
        mail.message.id = %id,
    );
    let _rendering = span.enter();

    let email = mailable
        .build()
        .and_then(|message| message.render(envelope, id, &context.config().mail.from));
    if email.is_err() {
        span.record("otel.status_code", "error");
    }

    email
}

/// The queued job that sends an encrypted email through a named mailer.
#[derive(Serialize, Deserialize)]
struct Deliver {
    mailer: String,
    email: String,
}

impl Job for Deliver {
    const NAME: &'static str = "laravel.mail.deliver.v1";

    fn options() -> JobOptions {
        JobOptions::new()
            .tries(3)
            .backoff([Duration::from_secs(10), Duration::from_secs(60)])
    }

    async fn handle(self, attempt: &Attempt) -> Result<()> {
        let email = Email::decrypt(&self.email)?;
        let manager = MailManager::of(&Context::expect("laravel::mail delivery"));

        match manager.mailer(&self.mailer)?.deliver(email).await {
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

/// Whether a provider refused the email in a way that retrying can't change: a 4xx other than
/// a timeout, a conflict, or a rate limit...
fn rejected(error: &Error) -> bool {
    error.chain().any(|source| {
        source.is::<super::Rejected>()
            || source
                .downcast_ref::<crate::http::client::Error>()
                .and_then(crate::http::client::Error::response)
                .is_some_and(|response| super::permanent(response.status().as_u16()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Env;
    use crate::config::mail::Resend;
    use crate::crypt::{Cipher, Encrypter};
    use crate::http::client;
    use crate::mail::Message;

    fn app() -> crate::Application {
        crate::Application::configure()
            .replace_env(Env::default())
            .with_config(|config, _| {
                config.app.key = Some(Encrypter::generate_key(Cipher::Aes256Cbc));
                config.mail.add_mailer("resend", Resend::new("re_test"));
                config.mail.default = "resend".into();
            })
            .create()
    }

    #[tokio::test]
    async fn queued_email_is_encrypted_in_the_job_payload() {
        app()
            .scope(async || {
                let queue = crate::queue::fake();

                super::super::to("taylor@laravel.com")
                    .queue(Message::new().subject("Your sign-in code is 913642"))
                    .on_queue("mail")
                    .await
                    .unwrap();

                let pushed = queue.pushed::<Deliver>();
                assert_eq!((pushed.len(), pushed[0].queue()), (1, "mail"));
                let job = pushed[0].job();
                assert!(!serde_json::to_string(job).unwrap().contains("913642"));
                let email = Email::decrypt(&job.email).unwrap();
                assert_eq!(
                    (job.mailer.as_str(), email.subject()),
                    ("resend", "Your sign-in code is 913642")
                );
            })
            .await;
    }

    #[tokio::test]
    async fn only_permanent_provider_rejections_skip_retries() {
        app()
            .scope(async || {
                for (status, permanent) in [(422, true), (403, true), (409, false), (429, false), (503, false)] {
                    let _http = client::fake().with("api.resend.com/*", client::response().status(status));

                    let error = super::super::to("taylor@laravel.com")
                        .send(Message::new().text("Hi"))
                        .await
                        .unwrap_err();

                    assert_eq!(rejected(&error), permanent, "HTTP {status}");
                }

                let _http = client::fake().with("api.resend.com/*", client::failed_connection());
                let error = super::super::to("taylor@laravel.com")
                    .send(Message::new().text("Hi"))
                    .await
                    .unwrap_err();
                assert!(!rejected(&error));
            })
            .await;
    }

    #[cfg(feature = "ses")]
    #[tokio::test]
    async fn ses_rejections_skip_retries() {
        use crate::config::mail::Ses;

        for (status, error_type, permanent) in [(400, "MessageRejected", true), (503, "ServiceUnavailable", false)] {
            let server = axum::Router::new().fallback(move || async move {
                (
                    axum::http::StatusCode::from_u16(status).unwrap(),
                    [("x-amzn-ErrorType", error_type)],
                    axum::Json(serde_json::json!({ "message": "Email address is not verified." })),
                )
            });
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            tokio::spawn(async move { axum::serve(listener, server).await.unwrap() });
            let app = crate::Application::configure()
                .replace_env(Env::default())
                .with_config(move |config, _| {
                    config.mail.add_mailer(
                        "ses",
                        Ses::new()
                            .region("us-east-1")
                            .endpoint(endpoint)
                            .credentials("AKIDEXAMPLE", "secret"),
                    );
                    config.mail.default = "ses".into();
                })
                .create();

            let error = app
                .scope(async || {
                    super::super::to("taylor@laravel.com")
                        .send(Message::new().text("Hi"))
                        .await
                        .unwrap_err()
                })
                .await;

            assert_eq!(rejected(&error), permanent, "HTTP {status}: {error}");
        }
    }
}
