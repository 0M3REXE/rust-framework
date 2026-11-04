# SMS

- [Introduction](#introduction)
- [Configuration](#configuration)
    - [Telnyx](#telnyx)
    - [Adding senders](#adding-senders)
- [Sending messages](#sending-messages)
    - [Phone numbers](#phone-numbers)
    - [Queueing messages](#queueing-messages)
    - [Choosing a sender](#choosing-a-sender)
- [Testing](#testing)

<a name="introduction"></a>
## Introduction

Text messages reach users who aren't looking at their email, which makes them a good fit for sign-in codes and urgent alerts. `laravel::sms` sends text messages through [Telnyx](https://telnyx.com), and writes them to the log in development.

To text your users along with other channels, such as email, send a [notification](notifications.md#sms-messages) instead. Notifications use this page's configuration.

<a name="configuration"></a>
## Configuration

Laravel Rust reads its SMS configuration from these environment variables:

| Variable | Sets | Default |
| --- | --- | --- |
| `SMS_SENDER` | The default sender | `log` |
| `SMS_FROM` | The number, short code, or sender ID that messages come from | None |
| `SMS_QUEUE_CONNECTION`, `SMS_QUEUE` | Where [queued messages](#queueing-messages) go | The default queue connection and queue |

The `log` sender is the default, so a new application sends nothing until you choose Telnyx. It logs each message's recipient at `info`, and its text at `debug`.

<a name="telnyx"></a>
### Telnyx

Create an API key in the Telnyx portal, then select the `telnyx` sender:

```ini
SMS_SENDER=telnyx
SMS_FROM=+15555550100
TELNYX_KEY=KEY0123
```

Telnyx needs to know which number a message comes from, so set `SMS_FROM`, `TELNYX_MESSAGING_PROFILE_ID`, or both. With only a messaging profile, Telnyx picks a number from the profile's number pool.

Telnyx accepting a message doesn't mean a carrier delivers it. US carriers, for example, reject messages from numbers that aren't registered for 10DLC. Those failures appear in the message's status in the Telnyx portal, not as an error from `send`.

<a name="adding-senders"></a>
### Adding senders

To use a second Telnyx account or messaging profile, add a named sender in `src/app.rs`:

```rust
use laravel::config::sms::Telnyx;

Application::configure()
    .with_config(|config, env| {
        let key: String = env.get("TELNYX_ALERTS_KEY").unwrap_or_default();

        config.sms.add_sender("alerts", Telnyx::new(key).messaging_profile_id("40017f8e-49bd-4f6a-a7a2-9c1b5d7a2f61"));
    })
```

<a name="sending-messages"></a>
## Sending messages

`sms::to` takes the recipient's number, and `send` takes the text. Say your application has an `Order` [model](models.md), and your users table has a nullable `phone` column. This handler texts the customer when their order ships:

```rust
use laravel::sms;

pub async fn ship(Params(id): Params<i64>) -> laravel::Result<Redirect> {
    let order = Order::find_or_fail(id).await?;
    let customer = User::find_or_fail(order.user_id).await?;

    // Ship the order...

    if let Some(phone) = &customer.phone {
        sms::to(phone).send(format!("Order #{} has shipped.", order.id)).await?;
    }

    Ok(Redirect::back())
}
```

`send` waits for the provider to accept the message. To send from another number than `SMS_FROM`, pass an `sms::Message`:

```rust
use laravel::sms::{self, Message};

sms::to("+15555550123")
    .send(Message::new("Your order shipped.").from("+15555550199"))
    .await?;
```

Laravel Rust checks the message before it sends anything, so an invalid number or an empty text fails in the code that sends. It doesn't split long text. Telnyx splits a long message into parts and charges for each part.

<a name="phone-numbers"></a>
### Phone numbers

A recipient is a phone number in E.164 form, with its leading `+` and country code, such as `+15555550123`. `to` accepts a `&str`, a `String`, or a `PhoneNumber`. Laravel Rust removes spaces, dashes, dots, and parentheses, so `+1 (555) 555-0123` works too.

A number without a country code, such as `555-0123`, fails the send, because the same national number exists in many countries. Store numbers in E.164 form when users enter them.

<a name="queueing-messages"></a>
### Queueing messages

`queue` sends the message from a [queue worker](queues.md#running-the-worker), which retries it when the provider fails. Before you await it, you may delay the message and choose where its job goes:

```rust
use laravel::sms;
use laravel::time::ToSpan;

sms::to("+15555550123")
    .queue("Your order shipped.")
    .delay(5.minutes())
    .on_queue("sms")
    .await?;
```

The job holds the message encrypted with your application key, so sign-in codes are safe to queue. Like every job, it waits for the current [database transaction](queues.md#database-transactions) to commit, and a rollback discards it. Retries never send the message twice, because Telnyx recognizes a repeated request.

<a name="choosing-a-sender"></a>
### Choosing a sender

To send through a sender other than the default, name it with `sender`:

```rust
sms::to("+15555550123").sender("alerts").send("The deploy finished.").await?;
```

<a name="testing"></a>
## Testing

`sms::fake()` records messages instead of sending them. It checks each message as a real send would, so an invalid number fails the test:

```rust
use laravel::model::create;
use laravel::sms;
use laravel::testing::prelude::*;

#[laravel::test]
async fn customers_hear_when_their_order_ships(app: Application) -> laravel::Result<()> {
    let user = create!(User { name: "Taylor", email: "taylor@laravel.com", password: "password", phone: "+15555550123" }).await?;
    let order = create!(Order { user_id: user.id, total: 2500 }).await?;
    let sms = sms::fake();

    app.post(&format!("/orders/{}/ship", order.id)).await.assert_redirect();

    sms.assert_sent_where(|sms| sms.to() == "+15555550123" && sms.text().contains("has shipped"));

    Ok(())
}
```

`send` counts as sent, and `queue` counts as queued:

| Method | Asserts or returns |
| --- | --- |
| `assert_sent_where(predicate)`, `assert_queued_where(predicate)` | A sent, or queued, message matches the predicate |
| `assert_sent_times(count)`, `assert_queued_times(count)` | Exactly `count` messages were sent, or queued |
| `assert_nothing_sent()` | No message was sent or queued |
| `sent()`, `queued()` | Each sent, or queued, message, in order |

The predicate receives the message, with `to()`, `from()`, and `text()`. A queued message also has `connection()`, `queue()`, and `delay()`, for where its job would go:

```rust
sms.assert_queued_where(|sms| sms.queue() == "sms" && sms.delay() == 5.minutes());
```
