//! Send text messages through Telnyx, or into the log.
//!
//! `sms::to` names the recipient, and `send` or `queue` sends a message:
//!
//! ```no_run
//! use laravel::sms;
//! use laravel::time::ToSpan;
//!
//! # async fn example() -> laravel::Result<()> {
//! sms::to("+15555550123").send("Your sign-in code is 913642").await?;
//! sms::to("+15555550123").queue("Your order shipped.").delay(5.minutes()).await?;
//! sms::sender("alerts").to("+15555550123").send("The deploy finished.").await?;
//! # Ok(()) }
//! ```
//!
//! Each send checks the message before it returns, so an invalid number or an empty text fails
//! the send. Named senders choose the provider. The `SMS_SENDER` variable selects the default.

mod fake;
mod message;
mod pending;
mod telnyx;

use tracing::Instrument;

use crate::config::Config;
use crate::config::sms::SenderConfig;
use crate::foundation::logging::SMS_TARGET;
use crate::Result;

pub(crate) use self::fake::Fakes;
pub use self::fake::{QueuedSms, SmsFake, fake};
pub use self::message::{Message, PhoneNumber, SentSms, Sms};
pub use self::pending::{PendingQueue, PendingSend, PendingSms};
pub(crate) use self::pending::{Rendered, queue_placement};

/// Start a text message to this number, then `send` or `queue` it.
///
/// ```no_run
/// use laravel::sms;
///
/// # async fn example() -> laravel::Result<()> {
/// sms::to("+15555550123").send("Your table is ready.").await?;
/// # Ok(()) }
/// ```
pub fn to(number: impl Into<PhoneNumber>) -> PendingSms {
    PendingSms::new().to(number)
}

/// Start a text message that a named sender sends, rather than the default sender.
///
/// ```no_run
/// use laravel::sms;
///
/// # async fn example() -> laravel::Result<()> {
/// sms::sender("alerts").to("+15555550123").send("The deploy finished.").await?;
/// # Ok(()) }
/// ```
pub fn sender(name: impl Into<String>) -> PendingSms {
    PendingSms::new().sender(name)
}

/// Check that the default sender is defined and the SMS queue connection exists, at startup.
pub(crate) fn validate(config: &Config) -> Result<(), String> {
    let sms = &config.sms;
    if !sms.senders.contains_key(&sms.default) {
        return Err(format!("default SMS sender `{}` isn't defined", sms.default));
    }
    if let Some(connection) = &sms.queue_connection
        && !config.queue.connections.contains_key(connection)
    {
        return Err(format!("SMS queue connection `{connection}` isn't configured"));
    }

    Ok(())
}

/// Send the message through the named sender in an `sms.send` span...
async fn deliver(name: &str, sender: &SenderConfig, sms: &Sms) -> Result<SentSms> {
    let driver = match sender {
        SenderConfig::Telnyx(_) => "telnyx",
        SenderConfig::Log => "log",
    };
    let span = tracing::debug_span!(
        target: SMS_TARGET,
        "sms",
        otel.name = "sms.send",
        otel.status_code = tracing::field::Empty,
        sms.sender = name,
        sms.driver = driver,
        sms.message.id = %sms.id(),
        sms.provider.message_id = tracing::field::Empty,
    );
    let sent = match sender {
        SenderConfig::Telnyx(settings) => telnyx::send(settings, sms).instrument(span.clone()).await,
        SenderConfig::Log => Ok(span.in_scope(|| log(sms))),
    };

    match &sent {
        Ok(sent) => {
            if let Some(id) = sent.id() {
                span.record("sms.provider.message_id", id);
            }
            tracing::debug!(
                target: SMS_TARGET,
                sender = name,
                id = sms.id(),
                provider_id = sent.id(),
                "SMS sent",
            );
        }
        Err(_) => {
            span.record("otel.status_code", "error");
        }
    }

    sent
}

/// Write the message to the log instead of sending it, with its text only at `debug`...
fn log(sms: &Sms) -> SentSms {
    tracing::info!(target: SMS_TARGET, id = sms.id(), from = sms.from(), to = %sms.to(), "SMS logged");
    tracing::debug!(target: SMS_TARGET, id = sms.id(), text = sms.text(), "SMS logged text");

    SentSms::default()
}
