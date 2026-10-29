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
- [Tracing and logging](#tracing-and-logging)
- [Current scope](#current-scope)

<a name="introduction"></a>
## Introduction

`laravel::sms` sends text messages through Telnyx. In development, it writes them to the log:

```rust
use laravel::sms;

sms::to("+15555550123").send("Your sign-in code is 913642").await?;
```

<a name="configuration"></a>
## Configuration

`config.sms` names the default sender, the default `from` number, and the senders themselves. Laravel Omega reads it from the environment, so most applications only set variables:

| Field | Variable | Default |
| --- | --- | --- |
| `default` | `SMS_SENDER` | `log` |
| `from` | `SMS_FROM` | None |
| `queue_connection` | `SMS_QUEUE_CONNECTION` | The default queue connection |
| `queue` | `SMS_QUEUE` | The connection's default queue |
| `senders["telnyx"]` | `TELNYX_KEY` or `TELNYX_API_KEY`, and `TELNYX_MESSAGING_PROFILE_ID` | No key and no messaging profile |

The `log` sender is the default. It logs each message's `from` value, recipient, and ID at `info`, and its text at `debug`. It sends nothing.

> [!NOTE]
> The default sender must exist when the application boots. A missing Telnyx key fails when you send, not at startup.

<a name="telnyx"></a>
### Telnyx

Create an API key in the Telnyx portal, then select the sender:

```dotenv
SMS_SENDER=telnyx
SMS_FROM=+15555550100
TELNYX_KEY=KEY0123
```

The sender also reads `TELNYX_API_KEY`, the variable that Telnyx's SDKs use, when `TELNYX_KEY` isn't set.

The `telnyx` sender calls Telnyx's `POST /v2/messages` with the API key as a bearer token. Each request has a ten-second timeout. Telnyx needs to know which number the message comes from, so set at least one of these:

- `SMS_FROM`, a number, short code, or alphanumeric sender ID from your Telnyx account.
- `TELNYX_MESSAGING_PROFILE_ID`, a messaging profile. Without `SMS_FROM`, Telnyx picks a number from the profile's number pool.

When both are set, each request sends both.

Each request sends the message's ID as its `Idempotency-Key`. When a retry repeats a request that Telnyx already accepted, Telnyx returns its first response instead of sending the message again, for up to 24 hours. The `telnyx` sender uses the [HTTP client](http-client.md), so the [HTTP fake](http-client.md#testing) can stand in for Telnyx in your tests.

<a name="adding-senders"></a>
### Adding senders

To use a second Telnyx account or messaging profile, add a named sender in your application's configuration hook:

```rust
use laravel::config::sms::Telnyx;

Application::configure()
    .with_config(|config, env| {
        config.sms.add_sender(
            "alerts",
            Telnyx::new(env.get::<String>("TELNYX_ALERTS_KEY").unwrap_or_default())
                .messaging_profile_id("40017f8e-49bd-4f6a-a7a2-9c1b5d7a2f61"),
        );
    })
```

`add_sender` replaces any sender with the same name. `SenderConfig::Log` defines another log sender.

<a name="sending-messages"></a>
## Sending messages

`sms::to` takes the recipient's number. `send` takes the message as a `&str`, a `String`, or a `Message`:

```rust
use laravel::sms::{self, Message};

sms::to("+15555550123").send("Your table is ready.").await?;

sms::to(&user.phone)
    .send(Message::new("Your order shipped.").from("+15555550199"))
    .await?;
```

`Message::from` replaces `SMS_FROM` for that message. `send` waits for the provider to accept the message and returns a `SentSms`, whose `id` is the provider's ID for the message. It doesn't wait for a database transaction to commit.

A provider that accepts a message hasn't delivered it yet. Carriers can still reject it, such as a US carrier that requires a 10DLC-registered number. Those failures appear later in the message's status in the Telnyx portal, not as an error from `send`.

Laravel Omega checks the message before any sender runs. The number must be valid, as the next section describes. The text can't be empty, and the `from` value can't contain control characters. Laravel Omega doesn't count or split the text. Telnyx splits a long message into parts and charges for each part.

<a name="phone-numbers"></a>
### Phone numbers

A recipient is a `PhoneNumber` in E.164 form, such as `+15555550123`. `to` accepts a `&str`, a `String`, or a `PhoneNumber`. Spaces, dashes, dots, and parentheses are removed, so `+1 (555) 555-0123` reaches Telnyx as `+15555550123`.

A number needs its leading `+` and country code. `555-0123` fails the send, because the same national number exists in many countries. Store numbers in E.164 form when users enter them.

<a name="queueing-messages"></a>
### Queueing messages

`queue` sends the message from a [queue worker](queues.md#running-the-worker), which retries it when the provider fails. Before you await it, you can delay the message and choose where its job goes:

```rust
use laravel::time::ToSpan;

sms::to("+15555550123")
    .queue("Your order shipped.")
    .delay(5.minutes())
    .on_queue("sms")
    .await?;
```

`queue` checks the message in the code that sends it, then dispatches a delivery job that holds the message, encrypted with the application key. Sign-in codes are safe to queue. A worker decrypts the message with the current key or a previous key.

Like other jobs, the delivery job waits for the current database transaction to commit, and a rollback discards it. The job allows three attempts, ten seconds and then a minute apart. Every attempt sends the same idempotency key. If Telnyx rejects the message with a `4xx` status, the job fails without another attempt. The exceptions are `408` and `429`, and a `409` that says a request with the same idempotency key is still running. Those try again. `SMS_QUEUE_CONNECTION` and `SMS_QUEUE` choose where delivery jobs go.

<a name="choosing-a-sender"></a>
### Choosing a sender

To send through a sender other than the default, start with `sms::sender`:

```rust
sms::sender("alerts").to("+15555550123").send("The deploy finished.").await?;
```

An unknown sender name fails the send.

<a name="testing"></a>
## Testing

`sms::fake()` records messages instead of sending them:

```rust
let sms = laravel::sms::fake();

app.post("/login/code").await.assert_ok();

sms.assert_sent_where(|sms| sms.to() == "+15555550123" && sms.text().starts_with("Your sign-in code"));
```

The fake records the checked `Sms`, so an invalid number fails the test as it would fail a real send. `send` counts as sent, and `queue` counts as queued.

| Method | Asserts or returns |
| --- | --- |
| `assert_sent_where(predicate)`, `assert_queued_where(predicate)` | A sent, or queued, message matches the predicate |
| `assert_sent_times(count)`, `assert_queued_times(count)` | Exactly `count` messages were sent, or queued |
| `assert_nothing_sent()` | No message was sent or queued |
| `sent()` | Each sent `Sms`, in order |
| `queued()` | Each queued message, in order, as a `QueuedSms` |

An `Sms` has `to()`, `from()`, `text()`, and `id()`. `to()` returns the number in E.164 form, and compares equal to a `&str`. A `QueuedSms` dereferences to its `Sms`, and adds `connection()`, `queue()`, and `delay()` for where its delivery job would go.

The fake records queued messages when the current transaction commits. Keep the handle alive while you exercise the application. Dropping it restores the enclosing fake. Requests and scopes within one application share the fake. Separate applications don't.

<a name="tracing-and-logging"></a>
## Tracing and logging

Each send runs in an `sms.send` span with the sender's name, its driver, the message's ID, and the provider's message ID. A successful send logs `SMS sent` at `debug`. Both use the `laravel::sms` target.

<a name="current-scope"></a>
## Current scope

Laravel Omega sends SMS through Telnyx and the log. It has no other providers, failover senders, senders from packages, MMS, background sends, delivery status webhooks, or incoming messages. To send text messages to your users with a notification, see [Notifications](notifications.md).
