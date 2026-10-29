# Notifications

- [Introduction](#introduction)
- [Writing notifications](#writing-notifications)
    - [Mail messages](#mail-messages)
    - [SMS messages](#sms-messages)
- [Notifiables](#notifiables)
- [Choosing channels for each notifiable](#choosing-channels)
- [Sending notifications](#sending-notifications)
    - [Queueing notifications](#queueing-notifications)
- [Testing](#testing)
- [Current scope](#current-scope)

<a name="introduction"></a>
## Introduction

A notification tells your users that something happened, such as an invoice that was paid. It can reach each user by email, by text message, or both:

```rust
use laravel::notification;

notification::to(&team.members).send(InvoicePaid { invoice }).await?;
```

Each member gets messages of their own, built for them and addressed to them. Email goes through [mail](mail.md) and text messages through [SMS](sms.md), with the same configuration and queues.

<a name="writing-notifications"></a>
## Writing notifications

A notification is a struct that implements `Notification` for the type it notifies. `Channels` lists the channels it uses: `Mail`, `Sms`, or a tuple of both:

```rust
use laravel::notification::{Mail, Notification, Sms};

pub struct InvoicePaid {
    pub invoice: Invoice,
}

impl Notification<User> for InvoicePaid {
    type Channels = (Mail, Sms);
}
```

Each listed channel needs a trait of its own: `ToMail` for `Mail`, and `ToSms` for `Sms`. If you list a channel and leave out its trait, the `impl` fails to compile. A notification that only sends email writes `type Channels = Mail;`.

The notifiable type is a parameter, so a notification can implement `Notification<User>` and `Notification<Team>`, and send different messages to each.

<a name="mail-messages"></a>
### Mail messages

`ToMail::mail` returns the [mailable](mail.md#writing-mailables) that one notifiable receives:

```rust
use laravel::mail::Mailable;
use laravel::notification::ToMail;

#[derive(Mailable)]
#[mail(subject = "Invoice #{invoice_id} is paid")]
pub struct InvoicePaidEmail {
    pub name: String,
    pub invoice_id: u64,
}

impl ToMail<User> for InvoicePaid {
    fn mail(&self, user: &User) -> laravel::Result<impl Mailable> {
        Ok(InvoicePaidEmail { name: user.name.clone(), invoice_id: self.invoice.id })
    }
}
```

`mail` can return any mailable: a derived one, one that [builds its message itself](mail.md#building-the-message-yourself), or a `Message`. Laravel Omega adds the notifiable's address to the email's recipients, alongside any recipients the mailable sets.

<a name="sms-messages"></a>
### SMS messages

`ToSms::sms` returns the text message that one notifiable receives:

```rust
use laravel::notification::ToSms;
use laravel::sms;

impl ToSms<User> for InvoicePaid {
    fn sms(&self, _user: &User) -> laravel::Result<sms::Message> {
        Ok(sms::Message::new(format!("Invoice #{} is paid. Thanks!", self.invoice.id)))
    }
}
```

The message goes to the notifiable's number, from `SMS_FROM` unless the message sets `from`.

`mail` and `sms` run once for each notifiable, in the code that sends the notification. URLs, configuration, and [context values](context.md) come from that code. An error from either one fails the send.

<a name="notifiables"></a>
## Notifiables

A notifiable is a type that receives notifications, such as `User`. Implement `ReceivesMail` and `ReceivesSms` to give its address and number:

```rust
use laravel::mail::Address;
use laravel::notification::{ReceivesMail, ReceivesSms};
use laravel::sms::PhoneNumber;

impl ReceivesMail for User {
    fn mail_address(&self) -> Option<Address> {
        Some(Address::new(&self.email).with_name(&self.name))
    }
}

impl ReceivesSms for User {
    fn sms_number(&self) -> Option<PhoneNumber> {
        self.phone.as_deref().map(PhoneNumber::new)
    }
}
```

A notifiable needs the trait for each channel its notifications list. Sending an SMS notification to a type without `ReceivesSms` fails to compile.

When `mail_address` or `sms_number` returns `None`, the notifiable doesn't receive that channel, and the send skips it without an error. Use `None` for a user who signed up without a phone number.

<a name="choosing-channels"></a>
## Choosing channels for each notifiable

By default, every notifiable receives every channel in `Channels`. To decide for each notifiable, override `channels` and add the channels it receives:

```rust
use laravel::notification::Selected;

impl Notification<User> for InvoicePaid {
    type Channels = (Mail, Sms);

    fn channels(&self, user: &User, channels: &mut Selected<Self, User>) {
        channels.add::<Mail>();

        if user.sms_alerts && self.invoice.amount >= 10_000 {
            channels.add::<Sms>();
        }
    }
}
```

`add` accepts only a channel that the notification and the notifiable both support. Laravel Omega then drops channels whose address or number is `None`.

`channels` runs once for each notifiable, before any message is built. It can't wait or fail, so it can't query the database. Load preferences before you send, such as with the users themselves:

```rust
let members = users.with_notification_preferences(team.id).await?;

notification::to(&members).send(InvoicePaid { invoice }).await?;
```

One query loads every member's preferences, however many members the team has.

<a name="sending-notifications"></a>
## Sending notifications

`notification::to` takes the notifiables, and `send` sends the notification to each of them:

```rust
use laravel::notification;

notification::to(&user).send(InvoicePaid { invoice }).await?;
```

`to` accepts a reference to one notifiable, a slice or `Vec` of them, a `Vec` of references, or an [`Authenticated`](authentication.md#retrieving-the-logged-in-user) user:

```rust
notification::to(&team.members).send(InvoicePaid { invoice: invoice.clone() }).await?;

let admins: Vec<&User> = team.members.iter().filter(|member| member.admin).collect();
notification::to(admins).send(InvoicePaid { invoice }).await?;
```

A notification can also borrow its data, as in `InvoicePaid<'a> { invoice: &'a Invoice }`. Sending builds every message before it returns, so the borrow ends when the `await` does.

Awaiting `send` picks each notifiable's channels and builds every message before it sends any. If one message fails to build, the send returns the error and sends nothing. A text message to an invalid number counts as a message that fails to build. Email then goes through the default mailer, and text messages through the default SMS sender, one after another. If a provider rejects a message, the send stops and returns the error. The messages before it are already sent.

<a name="queueing-notifications"></a>
### Queueing notifications

`queue` sends the messages from a [queue worker](queues.md#running-the-worker), which retries each one when its provider fails. Before you await it, you can delay the messages and choose where their jobs go:

```rust
use laravel::time::ToSpan;

notification::to(&team.members)
    .queue(InvoicePaid { invoice })
    .delay(5.minutes())
    .on_queue("notifications")
    .await?;
```

`queue` builds every message in the code that sends it, then dispatches one delivery job for each notifiable and channel, as [queued mail](mail.md#queueing-mail) and [queued SMS](sms.md#queueing-messages) do. A failed text message retries only that text message, never the email. Without `on_connection` and `on_queue`, email jobs use `MAIL_QUEUE_CONNECTION` and `MAIL_QUEUE`, and text message jobs use `SMS_QUEUE_CONNECTION` and `SMS_QUEUE`. Inside a database transaction, the jobs wait for the commit, and a rollback discards them.

<a name="testing"></a>
## Testing

`notification::fake()` records notifications instead of sending them:

```rust
use laravel::notification;

let notifications = notification::fake();

app.post("/invoices/42/pay").await.assert_ok();

notifications.assert_sent_where::<InvoicePaid>(|sent| {
    sent.mail().is_some_and(|email| email.has_to("taylor@laravel.com"))
        && sent.sms().is_some_and(|sms| sms.to() == "+15555550123")
});
notifications.assert_sent_where::<InvoicePaid>(|sent| {
    sent.mail().is_some_and(|email| email.has_to("james@laravel.com")) && sent.sms().is_none()
});
```

The fake records one `SentNotification` for each notifiable that received at least one channel. `mail()` returns the rendered `Email` and `sms()` the checked `Sms`, so your assertions cover channel choices and templates together. A template error or an invalid number fails the test as it would fail a real send.

| Method | Asserts or returns |
| --- | --- |
| `assert_sent::<T>()` | A notification of type `T` was sent or queued at least once |
| `assert_sent_where::<T>(predicate)` | A notification of type `T`, for one notifiable, matches the predicate |
| `assert_sent_times::<T>(count)` | Notifications of type `T` reached exactly `count` notifiables |
| `assert_not_sent::<T>()` | No notification of type `T` was sent or queued |
| `assert_nothing_sent()` | No notification was sent or queued |
| `sent::<T>()` | Each `SentNotification` of type `T`, in order |

`SentNotification::queued()` tells queued notifications from sent ones. The fake records queued notifications when the current transaction commits.

While the notification fake is active, notifications don't reach the [mail fake](mail.md#testing) or the [SMS fake](sms.md#testing). Without it, those fakes record each notification's messages like any other email or text message. Keep the handle alive while you exercise the application. Dropping it restores the enclosing fake.

<a name="current-scope"></a>
## Current scope

Notifications send email and text messages. There are no database or broadcast channels, and packages can't add channels yet. Notifications always use the default mailer and the default SMS sender.
