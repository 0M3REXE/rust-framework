//! Send email through Resend, Amazon SES, or a transport of your own.
//!
//! A [`Mailable`] builds a [`Message`]. `mail::to` names the recipients, and `send`, `queue`, or
//! `send_background` sends it:
//!
//! ```no_run
//! use laravel::mail::{self, Mailable, Message};
//! use laravel::view::{data, view};
//!
//! struct OrderShipped { order_id: u64 }
//!
//! impl Mailable for OrderShipped {
//!     fn build(self) -> laravel::Result<Message> {
//!         Ok(Message::new()
//!             .subject(format!("Order #{} has shipped", self.order_id))
//!             .view(view("mail.order-shipped", data! { order_id => self.order_id })))
//!     }
//! }
//!
//! # async fn example() -> laravel::Result<()> {
//! mail::to("taylor@laravel.com").send(OrderShipped { order_id: 42 }).await?;
//! mail::to("taylor@laravel.com").queue(OrderShipped { order_id: 42 }).await?;
//! mail::to("taylor@laravel.com").send_background(OrderShipped { order_id: 42 })?;
//! # Ok(()) }
//! ```
//!
//! Each send renders the message into an [`Email`] before it returns, so a view that fails to
//! render or an invalid address fails the send. Named mailers choose the transport. The
//! `MAIL_MAILER` variable selects the default.

mod address;
mod attachment;
mod drivers;
mod email;
mod fake;
mod message;
mod pending;
pub mod resend;
#[cfg(feature = "ses")]
mod ses;
mod text;
mod transport;

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

use crate::config::mail::{Mail as MailConfig, MailerConfig};
use crate::container::{Container, Inject};
use crate::context::Context;
use crate::{Error, Result};

pub use self::address::{Address, Recipients};
pub use self::attachment::Attachment;
pub(crate) use self::drivers::Factories;
pub use self::drivers::{Drivers, MailerDefinition};
pub use self::email::{Email, SentMessage, TransportOption};
pub use self::fake::{MailFake, QueuedEmail, fake};
pub use self::message::{Body, Mailable, Message};

pub use self::pending::{PendingMail, PendingQueue, PendingSend};
pub(crate) use self::pending::{Rendered, queue_placement};
pub use self::transport::Transport;
/// Implement [`Mailable`] for a struct whose fields are its view's data.
///
/// ```no_run
/// use laravel::mail::{self, Attachment, Mailable};
///
/// #[derive(Mailable)]
/// #[mail(subject = "Order #{order_id} has shipped")]
/// pub struct OrderShipped {
///     pub order_id: u64,
///     pub tracking_url: String,
///     #[mail(attach)]
///     pub invoice: Attachment,
/// }
///
/// # async fn example(invoice: Attachment) -> laravel::Result<()> {
/// let tracking_url = "https://acme.test/track/42".to_owned();
///
/// mail::to("taylor@laravel.com")
///     .queue(OrderShipped { order_id: 42, tracking_url, invoice })
///     .await?;
/// # Ok(()) }
/// ```
///
/// The message's view is `mail.order-shipped`, named after the struct in kebab case. The view
/// receives each field under its name, as `{{ order_id }}` and `{{ tracking_url }}`, so every field
/// type must implement `Serialize`. The derive passes the view to [`Message::view`], which renders
/// the HTML body and generates the text body.
///
/// These options go on the struct, in `#[mail(..)]`:
///
/// | Option | Sets | Default |
/// | --- | --- | --- |
/// | `view = "mail.shipped"` | The view | `mail.` and the struct's name in kebab case |
/// | `text = "mail.shipped-text"` | A view for the text body. Without `view`, the message has no HTML body | Text generated from the view |
/// | `subject = "Order #{order_id}"` | The subject. Each `{field}` placeholder shows that field with `Display`, and accepts format specs such as `{total:.2}` | The struct's name as words, such as `Order Shipped` |
///
/// These options go on a field:
///
/// | Option | Adds the field as | The view receives it |
/// | --- | --- | --- |
/// | `#[mail(to)]`, `cc`, `bcc`, `reply_to` | Recipients, such as a `User` with `From<&User> for Address` | Yes |
/// | `#[mail(attach)]` | An [`Attachment`] | No |
///
/// A send adds the recipients it names, as in `mail::to(&user)`, to the recipients from the fields.
/// Compute values such as URLs in a constructor, which runs in the sender's context as `build`
/// does. For tags, headers, or other message fields, implement [`Mailable`] yourself.
pub use laravel_omega_macros::Mailable;

use self::transport::{ErasedTransport, FailoverTransport, LazyTransport, LogTransport, Mailer};

/// Start an email to these recipients. Add more with `cc` and `bcc`, then `send`, `queue`, or
/// `send_background` a [`Mailable`].
///
/// ```no_run
/// use laravel::mail::{self, Message};
///
/// # async fn example() -> laravel::Result<()> {
/// mail::to(("taylor@laravel.com", "Taylor Otwell"))
///     .bcc("audit@example.com")
///     .send(Message::new().subject("Welcome").text("Thanks for signing up."))
///     .await?;
/// # Ok(()) }
/// ```
pub fn to(recipients: impl Recipients) -> PendingMail {
    PendingMail::new().to(recipients)
}

/// Start an email that a named mailer sends, rather than the default mailer.
///
/// ```no_run
/// use laravel::mail::{self, Message};
///
/// # async fn example() -> laravel::Result<()> {
/// mail::mailer("ses").to("taylor@laravel.com").send(Message::new().text("Hi")).await?;
/// # Ok(()) }
/// ```
pub fn mailer(name: impl Into<String>) -> PendingMail {
    PendingMail::new().mailer(name)
}

/// Send a mailable that sets its own recipients, now. See [`PendingMail::send`].
#[track_caller]
pub fn send<M: Mailable>(mailable: M) -> PendingSend<M> {
    PendingMail::new().send(mailable)
}

/// Send a mailable that sets its own recipients, from a queue worker. See [`PendingMail::queue`].
#[track_caller]
pub fn queue<M: Mailable>(mailable: M) -> PendingQueue<M> {
    PendingMail::new().queue(mailable)
}

/// Send a mailable that sets its own recipients, without waiting for the provider.
/// See [`PendingMail::send_background`].
///
/// # Errors
///
/// Fails as [`PendingMail::send_background`] does.
///
/// # Panics
///
/// Panics outside an application context.
#[track_caller]
pub fn send_background<M: Mailable>(mailable: M) -> Result<()> {
    PendingMail::new().send_background(mailable)
}

/// Render a mailable into the [`Email`] a transport would receive, without sending it. Use it to
/// preview an email or test a mailable on its own.
///
/// ```no_run
/// use laravel::mail::{self, Message};
///
/// # fn example() -> laravel::Result<()> {
/// let email = mail::render(Message::new().subject("Hi").html("<p>Hello</p>"))?;
///
/// assert_eq!(email.subject(), "Hi");
/// # Ok(()) }
/// ```
///
/// # Errors
///
/// Fails when the mailable can't be built, a view can't render, or a field is invalid. An email
/// without recipients renders.
///
/// # Panics
///
/// Panics outside an application context.
#[track_caller]
pub fn render<M: Mailable>(mailable: M) -> Result<Email> {
    let context = Context::expect("laravel::mail::render()");

    pending::render(&context, mailable, message::Envelope::default())
}

/// An email that sending again can't deliver, such as one over the size limit or one a provider
/// refused. A queued email fails without another attempt.
#[derive(Debug)]
struct Rejected(String);

impl fmt::Display for Rejected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Rejected {}

/// Whether a provider's HTTP status refuses the email for good: a 4xx other than a timeout, a
/// conflict, or a rate limit.
pub(crate) fn permanent(status: u16) -> bool {
    (400..500).contains(&status) && !matches!(status, 408 | 409 | 429)
}

/// Reject text that would break a header onto another line...
fn check_line(value: &str, what: &str) -> Result<()> {
    if value.chars().any(|c| c.is_control() && c != '\t') {
        return Err(Error::msg(
            500,
            format!(
                "{what} `{}` can't contain line breaks or control characters",
                value.escape_debug()
            ),
        ));
    }

    Ok(())
}

/// Accept only the characters that both Resend and SES allow in tag names and values...
fn check_token(value: &str, what: &str) -> Result<()> {
    let valid = !value.is_empty()
        && value.len() <= 256
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'));
    if !valid {
        return Err(Error::msg(
            500,
            format!(
                "{what} `{}` must be 1 to 256 ASCII letters, digits, `_`, or `-`",
                value.escape_debug()
            ),
        ));
    }

    Ok(())
}

/// The application's mailers, by name. A mailer's transport is created on its first send.
pub(crate) struct MailManager {
    default: String,
    mailers: Mutex<BTreeMap<String, Slot>>,
    drivers: Factories,
    services: Container,
    fakes: Arc<fake::Fakes>,
}

enum Slot {
    Defined(MailerConfig),
    Created(Mailer),
}

impl MailManager {
    pub(crate) fn new(config: &MailConfig, drivers: Factories, services: Container) -> Self {
        let mailers = config
            .mailers
            .iter()
            .map(|(name, mailer)| (name.clone(), Slot::Defined(mailer.clone())))
            .collect();

        Self {
            default: config.default.clone(),
            mailers: Mutex::new(mailers),
            drivers,
            services,
            fakes: Arc::default(),
        }
    }

    fn of(context: &Context) -> Inject<Self> {
        Inject::new(
            context
                .services()
                .built()
                .expect("the application registers its mail manager as an instance"),
        )
    }

    fn mailer(&self, name: &str) -> Result<Mailer> {
        let config = match self.mailers.lock().unwrap_or_else(PoisonError::into_inner).get(name) {
            None => return Err(Error::msg(500, format!("mailer `{name}` isn't defined"))),
            Some(Slot::Created(mailer)) => return Ok(mailer.clone()),
            Some(Slot::Defined(config)) => config.clone(),
        };

        // Create outside the lock, since a failover mailer resolves the mailers it uses...
        let created = Mailer {
            name: name.into(),
            driver: config.driver().to_ascii_lowercase().into(),
            transport: self.create(name, &config)?,
        };

        let mut mailers = self.mailers.lock().unwrap_or_else(PoisonError::into_inner);
        let slot = mailers.entry(name.to_owned()).or_insert(Slot::Defined(config));
        if let Slot::Defined(_) = slot {
            *slot = Slot::Created(created);
        }
        let Slot::Created(mailer) = slot else {
            unreachable!("the mailer was just created");
        };
        let mailer = mailer.clone();
        drop(mailers);

        Ok(mailer)
    }

    fn create(&self, name: &str, config: &MailerConfig) -> Result<Arc<dyn ErasedTransport>> {
        if let Some(factory) = self.drivers.0.get(&config.driver().to_ascii_lowercase()) {
            let definition = MailerDefinition::new(name, config.clone());
            return Ok(Arc::new(LazyTransport::new(
                definition,
                Arc::clone(factory),
                self.services.clone(),
            )));
        }

        match config {
            MailerConfig::Resend(settings) => Ok(Arc::new(resend::ResendTransport::new(settings.clone()))),
            #[cfg(feature = "ses")]
            MailerConfig::Ses(settings) => Ok(Arc::new(ses::SesTransport::new(settings.clone()))),
            #[cfg(not(feature = "ses"))]
            MailerConfig::Ses(_) => Err(Error::msg(500, format!("mailer `{name}` needs the `ses` feature"))),
            MailerConfig::Log => Ok(Arc::new(LogTransport)),
            MailerConfig::Failover(failover) => {
                let mailers = failover
                    .mailers
                    .iter()
                    .map(|mailer| self.mailer(mailer))
                    .collect::<Result<_>>()?;

                Ok(Arc::new(FailoverTransport::new(name, mailers)))
            }
            MailerConfig::Custom(mailer) => Err(Error::msg(
                500,
                format!(
                    "mailer `{name}` uses driver `{}`, which isn't registered",
                    mailer.driver
                ),
            )),
        }
    }
}

impl fmt::Debug for MailManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<String> = self
            .mailers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .keys()
            .cloned()
            .collect();
        f.debug_struct("MailManager")
            .field("default", &self.default)
            .field("mailers", &names)
            .finish_non_exhaustive()
    }
}
