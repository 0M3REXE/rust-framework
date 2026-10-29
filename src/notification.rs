//! Notify users by email and text message.
//!
//! A notification is a struct with [`#[notification]`](macro@crate::notification) on the impl
//! holding its `mail` and `sms` methods. The attribute implements [`Notification`], [`ToMail`],
//! and [`ToSms`] from them. `notification::to` names the notifiables, and `send` or `queue` delivers
//! the notification to each of them:
//!
//! ```no_run
//! use laravel::mail::{Address, Mailable};
//! use laravel::notification;
//! use laravel::notification::{ReceivesMail, ReceivesSms};
//! use laravel::sms::PhoneNumber;
//!
//! pub struct User { pub name: String, pub email: String, pub phone: Option<String> }
//!
//! impl ReceivesMail for User {
//!     fn mail_address(&self) -> Option<Address> {
//!         Some(Address::new(&self.email).with_name(&self.name))
//!     }
//! }
//!
//! impl ReceivesSms for User {
//!     fn sms_number(&self) -> Option<PhoneNumber> {
//!         self.phone.as_deref().map(PhoneNumber::new)
//!     }
//! }
//!
//! #[derive(Mailable)]
//! #[mail(subject = "Invoice #{invoice_id} is paid")]
//! pub struct InvoicePaidEmail { pub name: String, pub invoice_id: u64 }
//!
//! pub struct InvoicePaid { pub invoice_id: u64 }
//!
//! #[notification]
//! impl InvoicePaid {
//!     fn mail(&self, user: &User) -> laravel::Result<impl Mailable> {
//!         Ok(InvoicePaidEmail { name: user.name.clone(), invoice_id: self.invoice_id })
//!     }
//!
//!     fn sms(&self, _user: &User) -> laravel::Result<String> {
//!         Ok(format!("Invoice #{} is paid.", self.invoice_id))
//!     }
//! }
//!
//! # async fn example(user: User, team: Vec<User>) -> laravel::Result<()> {
//! notification::to(&user).send(InvoicePaid { invoice_id: 42 }).await?;
//! notification::to(&team).queue(InvoicePaid { invoice_id: 42 }).await?;
//! # Ok(()) }
//! ```

mod fake;

use std::any::type_name;
use std::fmt;
use std::future::IntoFuture;
use std::marker::PhantomData;
use std::panic::Location;

use futures_util::future::BoxFuture;

use crate::Result;
use crate::auth::Authenticated;
use crate::context::Context;
use crate::mail::{Address, Mailable};
use crate::queue::{Delay, Placement};
use crate::sms::PhoneNumber;

pub(crate) use self::fake::Fakes;
pub use self::fake::{NotificationFake, SentNotification, fake};

/// Something the application tells a notifiable about, such as a paid invoice.
///
/// `Channels` lists the channels each notifiable receives: one channel, such as [`Mail`], or a
/// tuple, such as `(Mail, Sms)`. Each listed channel needs its own trait: [`ToMail`] for `Mail`
/// and [`ToSms`] for `Sms`. The notifiable needs [`ReceivesMail`] or [`ReceivesSms`] too. If
/// either is missing, the `impl` fails to compile.
///
/// ```
/// use laravel::mail::{Address, Message};
/// use laravel::notification::{Mail, Notification, ReceivesMail, ToMail};
///
/// # pub struct User { pub email: String }
/// # impl ReceivesMail for User {
/// #     fn mail_address(&self) -> Option<Address> { Some(Address::new(&self.email)) }
/// # }
/// pub struct Deployed {
///     pub sha: String,
/// }
///
/// impl Notification<User> for Deployed {
///     type Channels = Mail;
/// }
///
/// impl ToMail<User> for Deployed {
///     fn mail(&self, _user: &User) -> laravel::Result<impl laravel::mail::Mailable> {
///         Ok(Message::new().subject("Deployed").text(format!("Deployed {}.", self.sha)))
///     }
/// }
/// ```
///
/// The notifiable type is a parameter, so one notification can have an implementation for users
/// and another for teams.
pub trait Notification<N>: Send + Sized {
    /// The channels each notifiable receives, unless [`channels`](Self::channels) picks others.
    type Channels: Channels<Self, N>;

    /// Pick the channels this notifiable receives. Without this method, every notifiable
    /// receives every channel in [`Channels`](Self::Channels).
    ///
    /// ```
    /// use laravel::mail::{Address, Message};
    /// use laravel::notification::{Mail, Notification, ReceivesMail, ReceivesSms, Selected, Sms, ToMail, ToSms};
    /// use laravel::sms::{self, PhoneNumber};
    ///
    /// pub struct User { pub email: String, pub phone: String, pub sms_alerts: bool }
    /// # impl ReceivesMail for User {
    /// #     fn mail_address(&self) -> Option<Address> { Some(Address::new(&self.email)) }
    /// # }
    /// # impl ReceivesSms for User {
    /// #     fn sms_number(&self) -> Option<PhoneNumber> { Some(PhoneNumber::new(&self.phone)) }
    /// # }
    /// pub struct InvoicePaid { pub amount: u64 }
    ///
    /// impl Notification<User> for InvoicePaid {
    ///     type Channels = (Mail, Sms);
    ///
    ///     fn channels(&self, user: &User, channels: &mut Selected<Self, User>) {
    ///         channels.add(Mail);
    ///
    ///         if user.sms_alerts && self.amount >= 10_000 {
    ///             channels.add(Sms);
    ///         }
    ///     }
    /// }
    /// # impl ToMail<User> for InvoicePaid {
    /// #     fn mail(&self, _: &User) -> laravel::Result<impl laravel::mail::Mailable> { Ok(Message::new()) }
    /// # }
    /// # impl ToSms<User> for InvoicePaid {
    /// #     fn sms(&self, _: &User) -> laravel::Result<sms::Message> { Ok(sms::Message::new("Paid")) }
    /// # }
    /// ```
    ///
    /// The method runs once for each notifiable, before any message is built, in the code that
    /// sends the notification. It can't wait or fail, so read preferences from the notifiable
    /// or the notification, and load them before you send.
    fn channels(&self, notifiable: &N, channels: &mut Selected<Self, N>) {
        let _ = notifiable;
        <Self::Channels as sealed::Channels<Self, N>>::add_all(channels);
    }
}

/// The email channel. A notification that lists it implements [`ToMail`], and its notifiables
/// implement [`ReceivesMail`].
#[derive(Debug, Clone, Copy)]
pub struct Mail;

/// The text message channel. A notification that lists it implements [`ToSms`], and its
/// notifiables implement [`ReceivesSms`].
#[derive(Debug, Clone, Copy)]
pub struct Sms;

/// A notification's email for one notifiable.
pub trait ToMail<N> {
    /// The email this notifiable receives. It can be any [`Mailable`], including a derived one.
    /// The send adds the notifiable's [mail address](ReceivesMail::mail_address) to its
    /// recipients.
    ///
    /// # Errors
    ///
    /// Return any error that keeps the email from being built, such as a route that can't be
    /// found. The send fails with it, before any message is sent.
    fn mail(&self, notifiable: &N) -> Result<impl Mailable>;
}

/// A notification's text message for one notifiable.
pub trait ToSms<N> {
    /// The text message this notifiable receives, sent to its
    /// [number](ReceivesSms::sms_number). In a [`#[notification]`](macro@crate::notification)
    /// impl, `sms` can return the text as a `String` or `&str` instead.
    ///
    /// # Errors
    ///
    /// Return any error that keeps the message from being built. The send fails with it, before
    /// any message is sent.
    fn sms(&self, notifiable: &N) -> Result<crate::sms::Message>;
}

/// A notifiable that receives notification email, such as a user.
///
/// ```
/// use laravel::mail::Address;
/// use laravel::notification::ReceivesMail;
///
/// pub struct User {
///     pub name: String,
///     pub email: Option<String>,
/// }
///
/// impl ReceivesMail for User {
///     fn mail_address(&self) -> Option<Address> {
///         let email = self.email.as_ref()?;
///
///         Some(Address::new(email).with_name(&self.name))
///     }
/// }
/// ```
pub trait ReceivesMail {
    /// The address that notification email goes to. `None` skips email for this notifiable.
    fn mail_address(&self) -> Option<Address>;
}

/// A notifiable that receives notification text messages, such as a user.
///
/// ```
/// use laravel::notification::ReceivesSms;
/// use laravel::sms::PhoneNumber;
///
/// pub struct User {
///     pub phone: Option<String>,
/// }
///
/// impl ReceivesSms for User {
///     fn sms_number(&self) -> Option<PhoneNumber> {
///         self.phone.as_deref().map(PhoneNumber::new)
///     }
/// }
/// ```
pub trait ReceivesSms {
    /// The number that notification text messages go to. `None` skips text messages for this
    /// notifiable.
    fn sms_number(&self) -> Option<PhoneNumber>;
}

/// A channel a notification can use: [`Mail`] or [`Sms`].
pub trait Channel<T, N>: sealed::Channel<T, N> {}

impl<T: ToMail<N>, N: ReceivesMail> Channel<T, N> for Mail {}

impl<T: ToSms<N>, N: ReceivesSms> Channel<T, N> for Sms {}

/// The channels a notification lists in [`Notification::Channels`]: one channel, or a tuple of
/// up to four.
pub trait Channels<T, N>: sealed::Channels<T, N> {}

impl<T, N, C: sealed::Channels<T, N>> Channels<T, N> for C {}

/// The channels one notifiable receives, which [`Notification::channels`] picks.
pub struct Selected<T, N> {
    channels: Vec<(&'static str, sealed::Prepare<T, N>)>,
    notification: PhantomData<fn(&T, &N)>,
}

impl<T, N> Selected<T, N> {
    const fn new() -> Self {
        Self {
            channels: Vec::new(),
            notification: PhantomData,
        }
    }

    /// Send this channel to the notifiable, as in `channels.add(Sms)`. Adding a channel twice
    /// sends it once.
    pub fn add<C: Channel<T, N> + Copy>(&mut self, channel: C) -> &mut Self {
        let _ = channel;
        self.push::<C>()
    }

    fn push<C: Channel<T, N>>(&mut self) -> &mut Self {
        if !self.channels.iter().any(|(name, _)| *name == C::NAME) {
            self.channels.push((C::NAME, C::prepare));
        }
        self
    }
}

impl<T, N> fmt::Debug for Selected<T, N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<&str> = self.channels.iter().map(|(name, _)| *name).collect();
        f.debug_tuple("Selected").field(&names).finish()
    }
}

/// A notifiable that notification `T` can reach, for [`NotificationFake::assert_sent_to`]. Every
/// `N` for which `T` implements `Notification<N>` implements it.
pub trait NotifiedBy<T> {
    #[doc(hidden)]
    fn __routes(&self) -> Vec<sealed::Route>;
}

impl<T: Notification<N>, N> NotifiedBy<T> for N {
    fn __routes(&self) -> Vec<sealed::Route> {
        <T::Channels as sealed::Channels<T, N>>::routes(self)
    }
}

/// One or more notifiables: a reference to one, a slice or `Vec` of them, a `Vec` of
/// references, or an [`Authenticated`] user.
///
/// ```no_run
/// use laravel::auth::Authenticated;
/// use laravel::mail::{Address, Message};
/// use laravel::notification::{self, Mail, Notification, ReceivesMail, ToMail};
///
/// # pub struct User { pub email: String, pub admin: bool }
/// # impl ReceivesMail for User {
/// #     fn mail_address(&self) -> Option<Address> { Some(Address::new(&self.email)) }
/// # }
/// # struct Deployed;
/// # impl Notification<User> for Deployed { type Channels = Mail; }
/// # impl ToMail<User> for Deployed {
/// #     fn mail(&self, _: &User) -> laravel::Result<impl laravel::mail::Mailable> { Ok(Message::new()) }
/// # }
/// # async fn example(user: Authenticated<User>, team: Vec<User>) -> laravel::Result<()> {
/// notification::to(&user).send(Deployed).await?;
/// notification::to(&team).send(Deployed).await?;
/// notification::to(&team[1..]).send(Deployed).await?;
/// notification::to(team.iter().filter(|user| user.admin).collect::<Vec<_>>()).send(Deployed).await?;
/// # Ok(()) }
/// ```
pub trait Notifiables<'a, N> {
    /// The notifiables, in order.
    fn into_notifiables(self) -> Vec<&'a N>;
}

impl<'a, N> Notifiables<'a, N> for &'a N {
    fn into_notifiables(self) -> Vec<&'a N> {
        vec![self]
    }
}

impl<'a, N> Notifiables<'a, N> for &'a [N] {
    fn into_notifiables(self) -> Vec<&'a N> {
        self.iter().collect()
    }
}

impl<'a, N> Notifiables<'a, N> for &'a Vec<N> {
    fn into_notifiables(self) -> Vec<&'a N> {
        self.iter().collect()
    }
}

impl<'a, N> Notifiables<'a, N> for Vec<&'a N> {
    fn into_notifiables(self) -> Vec<&'a N> {
        self
    }
}

impl<'a, N> Notifiables<'a, N> for &'a Authenticated<N> {
    fn into_notifiables(self) -> Vec<&'a N> {
        vec![&self.0]
    }
}

/// Start a notification to these notifiables, then `send` or `queue` it.
///
/// ```no_run
/// use laravel::mail::{Address, Message};
/// use laravel::notification::{self, Mail, Notification, ReceivesMail, ToMail};
///
/// # pub struct User { pub email: String }
/// # impl ReceivesMail for User {
/// #     fn mail_address(&self) -> Option<Address> { Some(Address::new(&self.email)) }
/// # }
/// # struct Deployed;
/// # impl Notification<User> for Deployed { type Channels = Mail; }
/// # impl ToMail<User> for Deployed {
/// #     fn mail(&self, _: &User) -> laravel::Result<impl laravel::mail::Mailable> { Ok(Message::new()) }
/// # }
/// # async fn example(team: Vec<User>) -> laravel::Result<()> {
/// notification::to(&team).send(Deployed).await?;
/// # Ok(()) }
/// ```
pub fn to<'a, N: Sync>(notifiables: impl Notifiables<'a, N>) -> PendingNotification<'a, N> {
    PendingNotification {
        notifiables: notifiables.into_notifiables(),
    }
}

/// A notification's notifiables, waiting for a notification to send. Start one with [`to`].
#[must_use = "a notification is sent only by `send` or `queue`"]
pub struct PendingNotification<'a, N> {
    notifiables: Vec<&'a N>,
}

impl<'a, N: Sync> PendingNotification<'a, N> {
    /// Send the notification now, and wait for each provider to accept each message. Await the
    /// result.
    ///
    /// Awaiting picks each notifiable's channels and builds every message before it sends any,
    /// so a message that fails to build sends none. Email goes through the default mailer, and
    /// text messages through the default SMS sender, one after another. The send doesn't wait
    /// for a database transaction to commit. Dropping it unawaited sends nothing.
    #[track_caller]
    pub fn send<T: Notification<N>>(self, notification: T) -> PendingSend<'a, N, T> {
        PendingSend {
            notifiables: self.notifiables,
            notification,
            caller: Location::caller(),
        }
    }

    /// Send the notification from a queue worker, which retries each message when its provider
    /// fails. Await the result.
    ///
    /// ```no_run
    /// use laravel::mail::{Address, Message};
    /// use laravel::notification::{self, Mail, Notification, ReceivesMail, ToMail};
    /// use laravel::time::ToSpan;
    ///
    /// # pub struct User { pub email: String }
    /// # impl ReceivesMail for User {
    /// #     fn mail_address(&self) -> Option<Address> { Some(Address::new(&self.email)) }
    /// # }
    /// # struct Deployed;
    /// # impl Notification<User> for Deployed { type Channels = Mail; }
    /// # impl ToMail<User> for Deployed {
    /// #     fn mail(&self, _: &User) -> laravel::Result<impl laravel::mail::Mailable> { Ok(Message::new()) }
    /// # }
    /// # async fn example(team: Vec<User>) -> laravel::Result<()> {
    /// notification::to(&team)
    ///     .queue(Deployed)
    ///     .delay(5.minutes())
    ///     .on_queue("notifications")
    ///     .await?;
    /// # Ok(()) }
    /// ```
    ///
    /// Awaiting builds every message before it dispatches any, then queues one delivery job for
    /// each notifiable and channel, as [`mail::PendingMail::queue`](crate::mail::PendingMail::queue)
    /// and [`sms::PendingSms::queue`](crate::sms::PendingSms::queue) do. Each job waits for the
    /// current database transaction to commit.
    #[track_caller]
    pub fn queue<T: Notification<N>>(self, notification: T) -> PendingQueue<'a, N, T> {
        PendingQueue {
            notifiables: self.notifiables,
            notification,
            placement: Placement::default(),
            caller: Location::caller(),
        }
    }
}

impl<N> fmt::Debug for PendingNotification<'_, N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingNotification")
            .field("notifiables", &self.notifiables.len())
            .finish()
    }
}

/// A notification on its way to its providers, sent when awaited. See
/// [`PendingNotification::send`].
#[must_use = "a notification is sent only when awaited"]
pub struct PendingSend<'a, N, T> {
    notifiables: Vec<&'a N>,
    notification: T,
    caller: &'static Location<'static>,
}

impl<'a, N: Sync, T: Notification<N> + 'a> IntoFuture for PendingSend<'a, N, T> {
    type Output = Result<()>;
    type IntoFuture = BoxFuture<'a, Self::Output>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(async move {
            let context = Context::expect_for("laravel::notification::send()", self.caller);
            let deliveries = prepare(&context, &self.notification, &self.notifiables)?;

            if let Some(recording) = Fakes::of(&context).active() {
                recording.record::<T>(deliveries, false);
                return Ok(());
            }
            for prepared in deliveries.into_iter().flat_map(|delivery| delivery.messages) {
                match prepared {
                    sealed::Prepared::Mail(email) => (*email).send(&context).await?,
                    sealed::Prepared::Sms(sms) => sms.send(&context).await?,
                }
            }

            Ok(())
        })
    }
}

impl<N, T> fmt::Debug for PendingSend<'_, N, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingSend")
            .field("notifiables", &self.notifiables.len())
            .field("notification", &type_name::<T>())
            .finish()
    }
}

/// A notification on its way to the queue, dispatched when awaited. See
/// [`PendingNotification::queue`].
#[must_use = "a notification is queued only when awaited"]
pub struct PendingQueue<'a, N, T> {
    notifiables: Vec<&'a N>,
    notification: T,
    placement: Placement,
    caller: &'static Location<'static>,
}

impl<N, T> PendingQueue<'_, N, T> {
    /// Dispatch the delivery jobs to this queue connection, rather than `MAIL_QUEUE_CONNECTION`
    /// and `SMS_QUEUE_CONNECTION`.
    pub fn on_connection(mut self, connection: impl Into<String>) -> Self {
        self.placement.connection = Some(connection.into());
        self
    }

    /// Dispatch the delivery jobs to this queue, rather than `MAIL_QUEUE` and `SMS_QUEUE`.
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

impl<'a, N: Sync, T: Notification<N> + 'a> IntoFuture for PendingQueue<'a, N, T> {
    type Output = Result<()>;
    type IntoFuture = BoxFuture<'a, Self::Output>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(async move {
            let context = Context::expect_for("laravel::notification::queue()", self.caller);
            let deliveries = prepare(&context, &self.notification, &self.notifiables)?;

            if let Some(recording) = Fakes::of(&context).active() {
                let record = move || async move {
                    recording.record::<T>(deliveries, true);
                    Ok(())
                };
                #[cfg(feature = "database")]
                return crate::db::after_commit(record).await;
                #[cfg(not(feature = "database"))]
                return record().await;
            }
            for prepared in deliveries.into_iter().flat_map(|delivery| delivery.messages) {
                match prepared {
                    sealed::Prepared::Mail(email) => (*email).queue(&context, &self.placement).await?,
                    sealed::Prepared::Sms(sms) => sms.queue(&context, &self.placement).await?,
                }
            }

            Ok(())
        })
    }
}

impl<N, T> fmt::Debug for PendingQueue<'_, N, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingQueue")
            .field("notifiables", &self.notifiables.len())
            .field("notification", &type_name::<T>())
            .field("placement", &self.placement)
            .finish()
    }
}

/// Pick each notifiable's channels and build their messages, leaving out notifiables that
/// receive none...
fn prepare<N, T: Notification<N>>(
    context: &Context,
    notification: &T,
    notifiables: &[&N],
) -> Result<Vec<sealed::Delivery>> {
    let mut deliveries = Vec::new();
    for notifiable in notifiables {
        let mut selected = Selected::new();
        notification.channels(notifiable, &mut selected);

        let mut messages = Vec::new();
        for (_, prepare) in selected.channels {
            messages.extend(prepare(notification, notifiable, context)?);
        }
        if !messages.is_empty() {
            let routes = <T::Channels as sealed::Channels<T, N>>::routes(notifiable);
            deliveries.push(sealed::Delivery { routes, messages });
        }
    }

    Ok(deliveries)
}

/// What a channel does, which only Laravel Omega implements for now...
mod sealed {
    use super::{Mail, ReceivesMail, ReceivesSms, Selected, Sms, ToMail, ToSms};
    use crate::Result;
    use crate::context::Context;

    /// A message one channel built for one notifiable.
    #[derive(Debug)]
    pub enum Prepared {
        Mail(Box<crate::mail::Rendered>),
        Sms(crate::sms::Sms),
    }

    pub type Prepare<T, N> = fn(&T, &N, &Context) -> Result<Option<Prepared>>;

    /// Where one channel reaches a notifiable, which the fake uses to tell notifiables apart.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum Route {
        Mail(Option<crate::mail::Address>),
        Sms(Option<crate::sms::PhoneNumber>),
    }

    /// The messages built for one notifiable, with where each listed channel reaches it.
    #[derive(Debug)]
    pub struct Delivery {
        pub routes: Vec<Route>,
        pub messages: Vec<Prepared>,
    }

    pub trait Channel<T, N> {
        const NAME: &'static str;

        fn route(notifiable: &N) -> Route;

        /// Build the notifiable's message, or `None` when the notifiable can't receive the channel.
        fn prepare(notification: &T, notifiable: &N, context: &Context) -> Result<Option<Prepared>>;
    }

    impl<T: ToMail<N>, N: ReceivesMail> Channel<T, N> for Mail {
        const NAME: &'static str = "mail";

        fn route(notifiable: &N) -> Route {
            Route::Mail(notifiable.mail_address())
        }

        fn prepare(notification: &T, notifiable: &N, context: &Context) -> Result<Option<Prepared>> {
            let Some(address) = notifiable.mail_address() else {
                return Ok(None);
            };
            let mailable = notification.mail(notifiable)?;

            crate::mail::Rendered::new(context, mailable, address).map(|email| Some(Prepared::Mail(Box::new(email))))
        }
    }

    impl<T: ToSms<N>, N: ReceivesSms> Channel<T, N> for Sms {
        const NAME: &'static str = "sms";

        fn route(notifiable: &N) -> Route {
            Route::Sms(notifiable.sms_number())
        }

        fn prepare(notification: &T, notifiable: &N, context: &Context) -> Result<Option<Prepared>> {
            let Some(number) = notifiable.sms_number() else {
                return Ok(None);
            };
            let message = notification.sms(notifiable)?;
            let sms = message.render(Some(number), context.config().sms.from.as_deref())?;

            Ok(Some(Prepared::Sms(sms)))
        }
    }

    pub trait Channels<T, N> {
        fn add_all(selected: &mut Selected<T, N>);

        fn routes(notifiable: &N) -> Vec<Route>;
    }

    impl<T, N> Channels<T, N> for Mail
    where
        Self: super::Channel<T, N>,
    {
        fn add_all(selected: &mut Selected<T, N>) {
            selected.push::<Self>();
        }

        fn routes(notifiable: &N) -> Vec<Route> {
            vec![<Self as Channel<T, N>>::route(notifiable)]
        }
    }

    impl<T, N> Channels<T, N> for Sms
    where
        Self: super::Channel<T, N>,
    {
        fn add_all(selected: &mut Selected<T, N>) {
            selected.push::<Self>();
        }

        fn routes(notifiable: &N) -> Vec<Route> {
            vec![<Self as Channel<T, N>>::route(notifiable)]
        }
    }

    macro_rules! tuples {
        ($($channel:ident),+) => {
            impl<T, N, $($channel: super::Channel<T, N>),+> Channels<T, N> for ($($channel,)+) {
                fn add_all(selected: &mut Selected<T, N>) {
                    $(selected.push::<$channel>();)+
                }

                fn routes(notifiable: &N) -> Vec<Route> {
                    vec![$(<$channel as Channel<T, N>>::route(notifiable)),+]
                }
            }
        };
    }

    tuples!(A);
    tuples!(A, B);
    tuples!(A, B, C);
    tuples!(A, B, C, D);
}
