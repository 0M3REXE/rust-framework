# Notifications

- [Introduction](#introduction)
- [Writing notifications](#writing-notifications)
    - [Mail messages](#mail-messages)
    - [SMS messages](#sms-messages)
    - [Slack messages](#slack-messages)
- [Notifiables](#notifiables)
- [Sending notifications](#sending-notifications)
    - [Queueing notifications](#queueing-notifications)
- [Choosing channels for each notifiable](#choosing-channels)
- [Package channels](#package-channels)
    - [Sending through a package channel](#sending-through-a-package-channel)
    - [Writing a channel](#writing-a-channel)
- [Testing](#testing)

<a name="introduction"></a>
## Introduction

A notification tells your users that something happened, such as an invoice that was paid. Where an [email](mail.md) is one message, a notification may reach each user on several channels at once: by email, by text message, in Slack, or through a [channel that a package adds](#package-channels), such as Discord.

Each notifiable gets messages of their own, built for them and addressed to them. Email goes through [mail](mail.md) and text messages through [SMS](sms.md), with the same configuration and queues. Laravel Rust has no database or broadcast channels.

<a name="writing-notifications"></a>
## Writing notifications

A notification is a struct with `#[notification]` on the `impl` that holds its messages. A `mail` method builds the email, an `sms` method builds the text message, and a notification may have both. You may keep your notifications in a module such as `src/notifications.rs`.

Say your application has an `Invoice` [model](models.md) and an `InvoicePaidEmail` [mailable](mail.md#writing-mailables). This notification tells a user that their invoice is paid:

```rust
use laravel::mail::Mailable;
use laravel::notification;

use crate::mail::InvoicePaidEmail;

pub struct InvoicePaid {
    pub invoice: Invoice,
}

#[notification]
impl InvoicePaid {
    fn mail(&self, user: &User) -> impl Mailable {
        InvoicePaidEmail { name: user.name.clone(), invoice_id: self.invoice.id }
    }

    fn sms(&self, _user: &User) -> String {
        format!("Invoice #{} is paid. Thanks!", self.invoice.id)
    }
}
```

The type of the second argument, `&User`, is the notifiable the notification goes to. Every method in the `impl` takes the same notifiable. To notify teams too, write a second `#[notification]` impl whose methods take `&Team`, as the [Slack example](#slack-messages) does.

The methods run once for each notifiable, in the code that sends the notification, so URLs, configuration, and [context values](context.md) come from that code. They can't be `async`. A method that can fail, such as one that builds a route URL, returns a `laravel::Result` of its message instead, and an error fails the send before any message goes out.

<a name="mail-messages"></a>
### Mail messages

`mail` returns the mailable that one notifiable receives: a derived mailable, one that [builds its message itself](mail.md#building-the-message-yourself), or a `Message`. The mailable above is an ordinary derived mailable:

```rust
use laravel::mail::Mailable;

#[derive(Mailable)]
#[mail(subject = "Invoice #{invoice_id} is paid")]
pub struct InvoicePaidEmail {
    pub name: String,
    pub invoice_id: i64,
}
```

Laravel Rust adds the notifiable's address to the email's recipients, so the mailable doesn't name them.

<a name="sms-messages"></a>
### SMS messages

`sms` returns the text as a `String` or a `&str`. To send from another number than `SMS_FROM`, return an `sms::Message` instead:

```rust
use laravel::sms;

fn sms(&self, _user: &User) -> sms::Message {
    sms::Message::new(format!("Invoice #{} is paid.", self.invoice.id)).from("+15555550199")
}
```

<a name="slack-messages"></a>
### Slack messages

`slack` returns a [`slack::Message`](slack.md#writing-messages), with blocks such as sections and buttons. Slack messages usually go to a team's channel rather than to one user. Say your application has a `Team` model with a `slack_channel_id` column. This second impl sends `InvoicePaid` to teams:

```rust
use laravel::notification;
use laravel::slack::{Button, Message, Section};
use laravel::url;

#[notification]
impl InvoicePaid {
    fn slack(&self, _team: &Team) -> laravel::Result<Message> {
        let url = url::route(invoices::show, [("invoice", self.invoice.id)])?;
        let amount = format!("${:.2}", self.invoice.total as f64 / 100.0);

        Ok(Message::new(format!("Invoice #{} is paid", self.invoice.id))
            .section(Section::new("Invoice paid.").field("Amount", amount))
            .actions([Button::link("View invoice", url)]))
    }
}
```

The message goes to the team's [Slack route](#notifiables). See [Slack](slack.md) to set up your Slack app and to handle buttons.

<a name="notifiables"></a>
## Notifiables

A notifiable is a type that receives notifications, such as `User`. Implement `ReceivesMail`, `ReceivesSms`, or `ReceivesSlack` for each channel it receives, to give its address, number, or [Slack route](slack.md#routing-notifications). Say your users table has a nullable `phone` column:

```rust
use laravel::mail::Address;
use laravel::notification::{ReceivesMail, ReceivesSlack, ReceivesSms};
use laravel::slack::Route;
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

impl ReceivesSlack for Team {
    fn slack_route(&self) -> Option<Route> {
        self.slack_channel_id.as_deref().map(Route::channel)
    }
}
```

When one of these methods returns `None`, the notifiable doesn't receive that channel, and the send skips it without an error. A user who signed up without a phone number still gets the email.

The compiler checks that a notifiable can receive each channel its notifications build, so sending an SMS notification to a type without `ReceivesSms` doesn't compile.

<a name="sending-notifications"></a>
## Sending notifications

To send a notification, name its notifiables with `notification::to`. Like email, most handlers should [queue](#queueing-notifications) their notifications, so the request doesn't wait for each provider:

```rust
use laravel::notification;

use crate::notifications::InvoicePaid;

pub async fn pay(Params(id): Params<i64>) -> laravel::Result<Redirect> {
    let invoice = Invoice::find_or_fail(id).await?;
    let customer = User::find_or_fail(invoice.user_id).await?;

    // Charge the invoice...

    notification::to(&customer).queue(InvoicePaid { invoice }).await?;

    Ok(Redirect::back())
}
```

`send` sends the messages now and waits for each provider to accept them. `to` accepts a reference to one notifiable, a slice or `Vec` of notifiables, or a `Vec` of references:

```rust
pub async fn notify_admins(admins: &[User], invoice: &Invoice) -> laravel::Result<()> {
    notification::to(admins).send(InvoicePaid { invoice: invoice.clone() }).await
}
```

Both ways build every message for every notifiable before they send any, so a template error or an invalid phone number sends nothing. Email goes through the default mailer, and text messages through the default SMS sender. With `send`, if a provider rejects a message, the send stops and returns its error, and the messages before it are already sent.

`to` also accepts an [`Authenticated<User>`](authentication.md#retrieving-the-logged-in-user). When the notification has impls for more than one notifiable type, as `InvoicePaid` does for users and teams, Rust can't tell which one an `Authenticated<User>` means, so pass the user inside it, as in `notification::to(&*user)`.

A notification may also borrow its data, as in `InvoicePaid<'a> { invoice: &'a Invoice }`, because sending builds every message before the `await` ends.

<a name="queueing-notifications"></a>
### Queueing notifications

`queue` sends the messages from a [queue worker](queues.md#running-the-worker), which retries each one when its provider fails. Before you await it, you may delay the messages and choose where their jobs go:

```rust
use laravel::time::ToSpan;

notification::to(&user)
    .queue(InvoicePaid { invoice })
    .delay(5.minutes())
    .on_queue("notifications")
    .await?;
```

`queue` builds every message in the code that sends it, then dispatches one job for each notifiable and channel, as [queued mail](mail.md#queueing-mail) and [queued SMS](sms.md#queueing-messages) do. A failed text message retries only that text message, never the email. Without `on_connection` and `on_queue`, email jobs use `MAIL_QUEUE_CONNECTION` and `MAIL_QUEUE`, and text message jobs use `SMS_QUEUE_CONNECTION` and `SMS_QUEUE`. Inside a database transaction, the jobs wait for the commit, and a rollback discards them.

<a name="choosing-channels"></a>
## Choosing channels for each notifiable

By default, every notifiable receives every channel the notification has. To let users choose, add a `channels` method that adds the channels each one receives. Say your users table has an `sms_alerts` column that users set in their settings:

```rust
use laravel::notification;
use laravel::notification::{Mail, Selected, Sms};

#[notification]
impl InvoicePaid {
    // `mail` and `sms` as before...

    fn channels(&self, user: &User, channels: &mut Selected<Self, User>) {
        channels.add(Mail);

        if user.sms_alerts && self.invoice.total >= 10_000 {
            channels.add(Sms);
        }
    }
}
```

`channels` runs once for each notifiable, before any message is built. It can't wait or fail, so it can't query the database. Load what it needs onto the notifiable or the notification before you send.

<a name="package-channels"></a>
## Package channels

Packages may add notification channels, such as Discord. As with mail and SMS, the compiler checks that the notification builds the channel's message and that the notifiable has somewhere to receive it.

<a name="sending-through-a-package-channel"></a>
### Sending through a package channel

To send through a package channel, mark a method in your `#[notification]` impl with `#[via(..)]` and the channel's type. Say a `discord_notifications` package provides a `Discord` channel, which sends a `DiscordMessage` to a webhook URL:

```rust
use discord_notifications::{Discord, DiscordMessage};
use laravel::notification;
use laravel::notification::Receives;

#[notification]
impl InvoicePaid {
    // `mail` and `sms` as before...

    #[via(Discord)]
    fn discord(&self, _user: &User) -> DiscordMessage {
        DiscordMessage::new(format!("Invoice #{} is paid.", self.invoice.id))
    }
}
```

The notifiable implements `Receives<Discord>`, whose `route` method returns where it receives the channel. The package decides the route's type. Say your users table has a nullable `discord_webhook_url` column:

```rust
impl Receives<Discord> for User {
    fn route(&self) -> Option<String> {
        self.discord_webhook_url.clone()
    }
}
```

A `channels` method adds package channels like any other, as in `channels.add(Discord)`. Queued messages on a package channel use the default queue connection and queue, unless you call `on_connection` or `on_queue`.

<a name="writing-a-channel"></a>
### Writing a channel

A channel is a unit struct with `#[notification::channel]` on its `impl`. The `impl` holds an async `send` function that takes a route and a message, and returns once the message is sent. This is the Discord channel a package would provide:

```rust
use laravel::http::client;
use laravel::notification;

#[derive(Clone, Copy)]
pub struct Discord;

#[derive(Serialize, Deserialize)]
pub struct DiscordMessage {
    pub content: String,
}

impl DiscordMessage {
    pub fn new(content: impl Into<String>) -> Self {
        Self { content: content.into() }
    }
}

#[notification::channel(name = "discord")]
impl Discord {
    async fn send(webhook_url: String, message: DiscordMessage) -> laravel::Result<()> {
        client::post(webhook_url).json(&message).ensure_successful().await?;

        Ok(())
    }

    fn check(message: &DiscordMessage) -> laravel::Result<()> {
        if message.content.chars().count() > 2000 {
            return Err(laravel::abort_with(500, "a Discord message holds at most 2,000 characters"));
        }

        Ok(())
    }
}
```

`send`'s argument types become the channel's route and message types. Both must implement `Serialize` and `Deserialize`, because a queued job stores them. `send` runs in the application's context, so it may read configuration and resolve services, such as a [config section](configuration.md#your-own-config-sections) that holds an API token.

The optional `check` function runs on each message as the notification builds it, so a message the provider would refuse fails in the code that sends it, and in tests. Use it for limits the provider documents, such as Discord's 2,000 characters.

The queue stores the channel's jobs under its `name`, so pick a name that stays the same when you move the type.

<a name="testing"></a>
## Testing

`notification::fake()` records notifications instead of sending them. The fake builds and renders each message as a real send would, so a template error or an invalid phone number fails the test:

```rust
use laravel::model::create;
use laravel::notification;
use laravel::testing::prelude::*;

#[laravel::test]
async fn paying_an_invoice_notifies_the_customer(app: Application) -> laravel::Result<()> {
    let user = create!(User { name: "Taylor", email: "taylor@laravel.com", password: "password" }).await?;
    let invoice = create!(Invoice { user_id: user.id, total: 120_000 }).await?;
    let notifications = notification::fake();

    app.post(&format!("/invoices/{}/pay", invoice.id)).await.assert_redirect();

    notifications.assert_sent_to::<InvoicePaid>(&user);
    notifications.assert_sent_to_where::<InvoicePaid>(&user, |sent| sent.sms().is_none());

    Ok(())
}
```

The fake records one `SentNotification` for each notifiable, and passes it to predicates. `mail()` returns the rendered email, `sms()` the text message, and `message::<Slack>()` or `message::<Discord>()` the message on that channel. Each returns `None` when the notifiable didn't receive the channel, as Taylor, with no phone number, didn't receive the text message above. To check a team's Slack message, create the team in the test too:

```rust
use laravel::notification::Slack;

let team = create!(Team { slack_channel_id: "C0123ABCDEF" }).await?;

// Pay the invoice...

notifications.assert_sent_to_where::<InvoicePaid>(&team, |sent| {
    sent.message::<Slack>().is_some_and(|message| message.text().contains(&format!("Invoice #{}", invoice.id)))
});
```

| Method | Asserts or returns |
| --- | --- |
| `assert_sent::<T>()` | A notification of type `T` was sent or queued at least once |
| `assert_sent_to::<T>(&notifiable)` | A notification of type `T` was sent or queued to this notifiable |
| `assert_sent_to_where::<T>(&notifiable, predicate)` | A notification of type `T` to this notifiable matches the predicate |
| `assert_not_sent_to::<T>(&notifiable)` | No notification of type `T` was sent or queued to this notifiable |
| `assert_sent_where::<T>(predicate)` | A notification of type `T`, for one notifiable, matches the predicate |
| `assert_sent_times::<T>(count)` | Notifications of type `T` reached exactly `count` notifiables |
| `assert_not_sent::<T>()` | No notification of type `T` was sent or queued |
| `assert_nothing_sent()` | No notification was sent or queued |
| `sent::<T>()` | Each `SentNotification` of type `T`, in order |

`SentNotification::queued()` tells queued notifications from sent ones.

While the notification fake is active, notifications don't reach the [mail fake](mail.md#testing) or the [SMS fake](sms.md#testing). Without it, those fakes record each notification's messages like any other email or text message.
