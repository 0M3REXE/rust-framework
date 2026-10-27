use std::any::{TypeId, type_name};
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::{Email, MailManager, Mailable};
use crate::context::Context;

/// Record email instead of sending it, for tests.
///
/// ```no_run
/// use laravel::mail::{self, Message};
///
/// # async fn example() -> laravel::Result<()> {
/// let mail = mail::fake();
///
/// mail::to("taylor@laravel.com").send(Message::new().subject("Welcome")).await?;
///
/// mail.assert_sent_where::<Message>(|email| email.has_to("taylor@laravel.com") && email.subject() == "Welcome");
/// # Ok(()) }
/// ```
///
/// The fake records the rendered [`Email`], so views render and fields are checked as they are
/// for real email. `send` and `send_background` count as sent, and `queue` counts as queued. Queued
/// email is recorded when the current database transaction commits, and background email when it
/// would start sending. Dropping the handle restores the enclosing fake. Every request and scope
/// in the application shares the fake. Other applications don't.
///
/// # Panics
///
/// Panics outside an application context.
#[track_caller]
pub fn fake() -> MailFake {
    let manager = MailManager::of(&Context::expect("laravel::mail::fake()"));
    let recording = Arc::new(Recording::default());
    manager
        .fakes
        .0
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(Arc::clone(&recording));

    MailFake {
        fakes: Arc::clone(&manager.fakes),
        recording,
    }
}

/// Recorded email, with assertions by mailable type. [`fake`] returns one.
#[must_use = "keep the fake alive while exercising the application"]
pub struct MailFake {
    fakes: Arc<Fakes>,
    recording: Arc<Recording>,
}

impl MailFake {
    /// The email sent with `send` or `send_background` from mailables of this type, in order.
    pub fn sent<M: Mailable>(&self) -> Vec<Email> {
        self.emails::<M>(Delivery::Sent)
    }

    /// The email queued from mailables of this type, in order.
    pub fn queued<M: Mailable>(&self) -> Vec<Email> {
        self.emails::<M>(Delivery::Queued)
    }

    /// Assert a mailable of this type was sent at least once.
    ///
    /// # Panics
    ///
    /// Panics when none was sent, listing what the fake recorded.
    #[track_caller]
    pub fn assert_sent<M: Mailable>(&self) -> &Self {
        self.assert_where::<M>(Delivery::Sent, |_| true)
    }

    /// Assert a sent mailable of this type matches the predicate.
    ///
    /// # Panics
    ///
    /// Panics when no sent email of this type matches, listing what the fake recorded.
    #[track_caller]
    pub fn assert_sent_where<M: Mailable>(&self, predicate: impl Fn(&Email) -> bool) -> &Self {
        self.assert_where::<M>(Delivery::Sent, predicate)
    }

    /// Assert a mailable of this type was sent exactly this many times.
    ///
    /// # Panics
    ///
    /// Panics when the count differs, listing what the fake recorded.
    #[track_caller]
    pub fn assert_sent_times<M: Mailable>(&self, expected: usize) -> &Self {
        self.assert_times::<M>(Delivery::Sent, expected)
    }

    /// Assert a mailable of this type was queued at least once.
    ///
    /// # Panics
    ///
    /// Panics when none was queued, listing what the fake recorded.
    #[track_caller]
    pub fn assert_queued<M: Mailable>(&self) -> &Self {
        self.assert_where::<M>(Delivery::Queued, |_| true)
    }

    /// Assert a queued mailable of this type matches the predicate.
    ///
    /// # Panics
    ///
    /// Panics when no queued email of this type matches, listing what the fake recorded.
    #[track_caller]
    pub fn assert_queued_where<M: Mailable>(&self, predicate: impl Fn(&Email) -> bool) -> &Self {
        self.assert_where::<M>(Delivery::Queued, predicate)
    }

    /// Assert a mailable of this type was queued exactly this many times.
    ///
    /// # Panics
    ///
    /// Panics when the count differs, listing what the fake recorded.
    #[track_caller]
    pub fn assert_queued_times<M: Mailable>(&self, expected: usize) -> &Self {
        self.assert_times::<M>(Delivery::Queued, expected)
    }

    /// Assert no mailable of this type was sent or queued.
    ///
    /// # Panics
    ///
    /// Panics when one was, listing what the fake recorded.
    #[track_caller]
    pub fn assert_not_sent<M: Mailable>(&self) -> &Self {
        self.assert_times::<M>(Delivery::Sent, 0)
            .assert_times::<M>(Delivery::Queued, 0)
    }

    /// Assert no email was sent or queued.
    ///
    /// # Panics
    ///
    /// Panics when any was, listing what the fake recorded.
    #[track_caller]
    pub fn assert_nothing_sent(&self) -> &Self {
        let recorded = self.recorded();
        assert!(recorded.is_empty(), "unexpected email was recorded: {recorded:?}");
        self
    }

    fn emails<M: Mailable>(&self, delivery: Delivery) -> Vec<Email> {
        self.recording
            .records()
            .iter()
            .filter(|record| record.mailable == TypeId::of::<M>() && record.delivery == delivery)
            .map(|record| record.email.clone())
            .collect()
    }

    #[track_caller]
    fn assert_where<M: Mailable>(&self, delivery: Delivery, predicate: impl Fn(&Email) -> bool) -> &Self {
        assert!(
            self.emails::<M>(delivery).iter().any(predicate),
            "no matching `{}` was {delivery}; recorded email: {:?}",
            type_name::<M>(),
            self.recorded(),
        );
        self
    }

    #[track_caller]
    fn assert_times<M: Mailable>(&self, delivery: Delivery, expected: usize) -> &Self {
        assert_eq!(
            self.emails::<M>(delivery).len(),
            expected,
            "unexpected number of `{}` {delivery}; recorded email: {:?}",
            type_name::<M>(),
            self.recorded(),
        );
        self
    }

    fn recorded(&self) -> Vec<String> {
        self.recording
            .records()
            .iter()
            .map(|record| {
                let to: Vec<String> = record.email.to().iter().map(ToString::to_string).collect();
                format!(
                    "{} {} via `{}` to [{}]: {:?}",
                    record.mailable_name,
                    record.delivery,
                    record.mailer,
                    to.join(", "),
                    record.email.subject(),
                )
            })
            .collect()
    }
}

impl fmt::Debug for MailFake {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MailFake")
            .field("recorded", &self.recorded())
            .finish_non_exhaustive()
    }
}

impl Drop for MailFake {
    fn drop(&mut self) {
        self.fakes
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|recording| !Arc::ptr_eq(recording, &self.recording));
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Delivery {
    Sent,
    Queued,
}

impl fmt::Display for Delivery {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Sent => "sent",
            Self::Queued => "queued",
        })
    }
}

#[derive(Debug, Default)]
pub(crate) struct Fakes(Mutex<Vec<Arc<Recording>>>);

impl Fakes {
    pub(super) fn active(&self) -> Option<Arc<Recording>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).last().cloned()
    }
}

#[derive(Debug, Default)]
pub(super) struct Recording(Mutex<Vec<Record>>);

#[derive(Debug)]
struct Record {
    mailable: TypeId,
    mailable_name: &'static str,
    mailer: String,
    delivery: Delivery,
    email: Email,
}

impl Recording {
    pub(super) fn record<M: Mailable>(&self, mailer: String, delivery: Delivery, email: Email) {
        let record = Record {
            mailable: TypeId::of::<M>(),
            mailable_name: type_name::<M>(),
            mailer,
            delivery,
            email,
        };
        self.records().push(record);
    }

    fn records(&self) -> MutexGuard<'_, Vec<Record>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
