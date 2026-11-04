# Slack

- [Introduction](#introduction)
- [Configuration](#configuration)
- [Setting up a Slack app](#setting-up-a-slack-app)
- [Routing notifications](#routing-notifications)
- [Posting to your users' workspaces](#posting-to-your-users-workspaces)
    - [Distributing your app](#distributing-your-app)
    - [Adding the app to a workspace](#adding-the-app-to-a-workspace)
    - [Routing to an installation](#routing-to-an-installation)
- [Writing messages](#writing-messages)
    - [Text and escaping](#text-and-escaping)
    - [Blocks](#blocks)
    - [Message options](#message-options)
    - [Slack's limits](#slacks-limits)
- [Buttons and menus](#buttons-and-menus)
    - [Receiving interactions](#receiving-interactions)
    - [Writing actions](#writing-actions)
    - [Menus](#menus)
    - [Replying to the user](#replying-to-the-user)
- [Testing](#testing)

<a name="introduction"></a>
## Introduction

Laravel Omega sends [notifications](notifications.md) to Slack as [Block Kit](https://docs.slack.dev/block-kit) messages. A message has text for notifications and screen readers, and blocks that lay it out: sections, fields, images, and buttons. Buttons and menus can run your code when someone clicks them.

```rust
use laravel::slack::{self, Button, Message, Section};

#[notification]
impl Deployed {
    fn slack(&self, _team: &Team) -> Message {
        Message::new(format!("{} was deployed", self.site.name))
            .header("Deployment finished")
            .section(Section::new(slack::markdown!("*{}* deployed `{}`", self.author, self.commit)).field("Duration", "42s"))
            .actions([Button::link("View deployment", &self.url).primary()])
    }
}

notification::to(&team).send(Deployed { site, author, commit, url }).await?;
```

Laravel Omega posts with a bot token and the Web API's `chat.postMessage`, the method Slack recommends for apps. It can also post to incoming webhooks.

<a name="configuration"></a>
## Configuration

Two environment variables configure Slack:

| Variable | What it is |
| --- | --- |
| `SLACK_BOT_TOKEN` | The bot token that posts to channels whose route has no token of its own. `SLACK_BOT_USER_OAUTH_TOKEN` works too. |
| `SLACK_SIGNING_SECRET` | The secret that checks the requests Slack sends when someone clicks a button. |

An application that posts only to its users' workspaces stores a token for each workspace instead, and can leave `SLACK_BOT_TOKEN` unset. See [Posting to your users' workspaces](#posting-to-your-users-workspaces).

<a name="setting-up-a-slack-app"></a>
## Setting up a Slack app

A Slack app posts the messages. To post to your own workspace, such as alerts for your team:

1. Open [Your Apps](https://api.slack.com/apps), select **Create New App**, then **From scratch**. Name the app and pick your workspace.
2. Open **OAuth & Permissions**. Under **Bot Token Scopes**, add `chat:write`.
3. Select **Install to Workspace**, then **Allow**.
4. Copy the **Bot User OAuth Token**, which starts with `xoxb-`, into `SLACK_BOT_TOKEN`.
5. Invite the app to each channel it posts to, by typing `/invite @YourApp` in the channel.

To post to any public channel without an invitation, add the `chat:write.public` scope too. Private channels always need the invitation. To change a message's name or icon with [`username` or `icon_emoji`](#message-options), add `chat:write.customize`.

<a name="routing-notifications"></a>
## Routing notifications

A notifiable implements `ReceivesSlack` to say where its Slack messages go:

```rust
use laravel::notification::ReceivesSlack;
use laravel::slack::Route;

impl ReceivesSlack for Team {
    fn slack_route(&self) -> Option<Route> {
        self.slack_channel_id.as_deref().map(Route::channel)
    }
}
```

`Route::channel` posts to a channel with `chat.postMessage`. It takes a channel ID, as in `C0123ABCDEF`, or a name, as in `#ops`. Prefer IDs, because they survive renames. To find a channel's ID, open the channel's details in Slack. The ID is at the bottom.

A user ID, as in `U0123ABCDEF`, posts to the user's direct messages with your app. Turn on the **Messages Tab** under **App Home** first.

`Route::webhook(url)` posts to an [incoming webhook](https://docs.slack.dev/messaging/sending-messages-using-incoming-webhooks) instead, which needs no token. Each webhook posts to one channel, chosen when the webhook is made, and ignores `username` and the icon. A string converts into a route too: a URL that starts with `https://` becomes a webhook, and anything else a channel.

When `slack_route` returns `None`, the notifiable doesn't receive Slack messages.

<a name="posting-to-your-users-workspaces"></a>
## Posting to your users' workspaces

A platform that sends notifications to its customers, such as deployment notifications to each team's channel, needs its app in each customer's workspace. Each customer adds your app with Slack's OAuth flow, which gives your application a bot token for their workspace.

<a name="distributing-your-app"></a>
### Distributing your app

1. In your app's settings, open **OAuth & Permissions**. Under **Redirect URLs**, add your callback URL, such as `https://example.com/slack/callback`. It must use HTTPS.
2. Add the bot token scopes your app needs, such as `chat:write` and `incoming-webhook`. With `incoming-webhook`, the person who adds the app picks a channel on Slack's consent screen.
3. Open **Manage Distribution** and activate public distribution. Your app can then be added to other workspaces without being listed in the Slack Marketplace.
4. Copy the **Client ID** and **Client Secret** from **Basic Information** into a [config section](configuration.md#your-own-config-sections) of your own:

```rust
use laravel::config::Section;

#[derive(Clone, Section)]
pub struct SlackApp {
    #[env("SLACK_CLIENT_ID", required)]
    pub client_id: String,

    #[env("SLACK_CLIENT_SECRET", required)]
    pub client_secret: String,
}
```

<a name="adding-the-app-to-a-workspace"></a>
### Adding the app to a workspace

Two routes add the app: one that sends the customer to Slack, and one that Slack sends them back to. The first stores a random `state` in the session, and the second checks it, so another site can't connect its workspace to your customer's team:

```rust
use laravel::config::Section;
use laravel::http::client;
use laravel::prelude::*;
use serde::Deserialize;

pub async fn connect(app: Section<SlackApp>, session: Session) -> Redirect {
    let state = laravel::str::random(40);
    session.put("slack_state", &state);

    Redirect::to(format!(
        "https://slack.com/oauth/v2/authorize?client_id={}&scope=chat:write,incoming-webhook&state={state}",
        app.client_id,
    ))
}

#[derive(Deserialize)]
struct Installed {
    ok: bool,
    access_token: String,
    team: Workspace,
    incoming_webhook: Webhook,
}

#[derive(Deserialize)]
struct Workspace {
    id: String,
}

#[derive(Deserialize)]
struct Webhook {
    channel_id: String,
    url: String,
}

pub async fn callback(app: Section<SlackApp>, teams: Inject<Teams>, request: Request) -> laravel::Result<Redirect> {
    let state = request.session()?.pull::<String>("slack_state");
    laravel::abort_unless(state.is_some() && state == request.query("state"), 403)?;
    let code = request.query("code").or_abort(400)?;

    let installed: Installed = client::post("https://slack.com/api/oauth.v2.access")
        .form([
            ("code", code.as_str()),
            ("client_id", app.client_id.as_str()),
            ("client_secret", app.client_secret.as_str()),
        ])
        .await?
        .json()?;
    laravel::abort_unless(installed.ok, 400)?;

    teams
        .connect_slack(SlackInstallation {
            workspace_id: installed.team.id,
            bot_token: laravel::crypt::encrypt_string(&installed.access_token)?,
            channel_id: installed.incoming_webhook.channel_id,
            webhook_url: laravel::crypt::encrypt_string(&installed.incoming_webhook.url)?,
        })
        .await?;

    Ok(Redirect::to("/settings/notifications"))
}
```

Slack sends the customer back with an error instead of a `code` when they cancel. `request.query("error")` holds it. The code expires after ten minutes.

The bot token and the webhook URL post to the customer's workspace, so store them encrypted, as above. `Teams` and `SlackInstallation` are your application's own types.

Link to the first route with an **Add to Slack** button on your team's settings page:

```html
<a href="/slack/connect">Add to Slack</a>
```

<a name="routing-to-an-installation"></a>
### Routing to an installation

Route each team's notifications with its own token. `Route::token` replaces `SLACK_BOT_TOKEN` for that route:

```rust
use laravel::notification::ReceivesSlack;
use laravel::slack::Route;

impl ReceivesSlack for Team {
    fn slack_route(&self) -> Option<Route> {
        let slack = self.slack.as_ref()?;

        Some(Route::channel(&slack.channel_id).token(&slack.bot_token))
    }
}
```

`bot_token` here holds the decrypted token, which your `Teams` service decrypts with `laravel::crypt::decrypt_string` when it loads the team.

To post to another channel later, such as one the team picks in your settings, store that channel's ID instead. The bot needs to be in the channel, unless the app has the `chat:write.public` scope and the channel is public. Ask the team to invite it with `/invite @YourApp`. A channel that the app can't post to fails the send with Slack's error, such as `not_in_channel`.

The webhook URL always posts to the channel picked during installation, even a private one, so `Route::webhook(&slack.webhook_url)` works too. A webhook can't change the message's name or icon.

<a name="writing-messages"></a>
## Writing messages

A `slack::Message` starts with its text. Slack shows the text in notifications, and screen readers read it instead of the blocks, so make it say what the blocks say:

```rust
use laravel::slack::Message;

let message = Message::new("Invoice #42 was paid by Taylor");
```

<a name="text-and-escaping"></a>
### Text and escaping

Slack reads `&`, `<`, and `>` as markup: `<!channel>` notifies a whole channel, and `<https://example.com|click>` is a link. Laravel Omega escapes these characters in every string you give a message, so a customer named `<!channel>` appears as written. Slack's other formatting still works in strings, such as `*bold*`, `_italic_`, and `` `code` ``.

`slack::Markdown` is the exception. Laravel Omega sends it as it is. These functions return it:

| Function | Returns |
| --- | --- |
| `slack::markdown!("*{}* paid", name)` | Markdown formatted like `format!`, with each argument escaped unless it's `Markdown` |
| `slack::mention(user_id)` | A mention that notifies the user, as in `<@U0123ABCDEF>` |
| `slack::link(url, label)` | A link with an escaped label |
| `slack::date(timestamp)` | A date and time that each reader sees in their own time zone |
| `Markdown::raw(markup)` | Markup you write yourself, such as `<!here>` |

Combine them with `markdown!`:

```rust
use laravel::slack;

let text = slack::markdown!(
    "{} deployed {} at {}",
    slack::mention(&deployer.slack_id),
    slack::link(&site.url, &site.name),
    slack::date(deployment.finished_at),
);
```

`markdown!` escapes arguments named inside the braces too, as in `"{name}"`. Never pass text that users wrote to `Markdown::raw`.

<a name="blocks"></a>
### Blocks

Each method adds a block, in order:

```rust
use laravel::slack::{Button, Image, Message, Section};

let message = Message::new("Invoice #42 was paid")
    .header("Invoice paid")
    .section(
        Section::new("Taylor paid invoice *#42*.")
            .field("Amount", "$1,200")
            .field("Plan", "Pro")
            .accessory(Image::new("https://example.com/avatars/taylor.png", "Taylor")),
    )
    .divider()
    .image("https://example.com/charts/revenue.png", "Revenue this month")
    .actions([
        Button::link("View invoice", "https://example.com/invoices/42").primary(),
        Button::link("Billing", "https://example.com/billing"),
    ])
    .context(["Sent by Example"]);
```

| Method | Adds |
| --- | --- |
| `header(text)` | Large, bold, plain text |
| `section(section)` | A `Section`, or text for one |
| `divider()` | A line between blocks |
| `image(url, alt_text)` | An image. For a title, pass `Image::new(url, alt_text).title(..)` to `block` |
| `actions(elements)` | Buttons and menus side by side |
| `context(elements)` | Small text and images |
| `block(block)` | Any block, including a `serde_json::Value` for blocks without a builder, such as `rich_text` |

A `Section` holds markdown text, up to ten fields in two columns, and an accessory beside them: a button, a menu, or an image. `field(label, value)` shows the label in bold above the value. `fields([("Amount", total), ("Plan", plan)])` adds several.

`actions` and `context` take an array or `Vec` of one kind of element. To mix kinds, pass a tuple:

```rust
use laravel::slack::{Button, Image, Select};

message
    .actions((Button::link("View", url), Select::new("Priority").option("High", SetPriority::high(7))))
    .context((Image::new(avatar_url, "Taylor"), "Deployed by Taylor"));
```

`Button::link(label, url)` opens a URL. `Button::action(label, action)` runs [your code](#writing-actions) when someone clicks it. `primary()` shows a button in green and `danger()` in red. `confirm("Refund $1,200?")` asks before the click counts, and `confirm(Confirm::new(..).title(..).confirm(..).deny(..))` labels the dialog.

To preview a message while you design it, print `message.builder_url()`. It links to Slack's Block Kit Builder with the message's blocks.

<a name="message-options"></a>
### Message options

| Method | Does |
| --- | --- |
| `thread(ts)` | Replies in the thread of the message with this timestamp |
| `reply_broadcast()` | Shows a threaded reply in the channel too |
| `username(name)` | Posts under this name. Needs the `chat:write.customize` scope |
| `icon_emoji(":rocket:")`, `icon_url(url)` | Posts with this icon. Needs `chat:write.customize` |
| `unfurl_links(false)`, `unfurl_media(false)` | Turns off link and media previews |

<a name="slacks-limits"></a>
### Slack's limits

Slack refuses messages over its Block Kit limits, such as 50 blocks a message, 3,000 characters of section text, and 75 characters in a button's label. Laravel Omega checks a message against these limits when the notification builds it. A message over a limit fails the send before any message is sent, with an error that names the block:

```text
the Slack message can't be sent: block 3 (section): text has 3,214 characters; Slack allows 3,000
```

The check runs in tests that fake notifications too. JSON blocks count toward the 50 blocks, but Laravel Omega doesn't check what's inside them.

When Slack refuses a message, the send fails with Slack's error, such as `channel_not_found` or `invalid_auth`. A [queued](notifications.md#queueing-notifications) message retries when Slack is rate limiting or down, and fails at once when it refuses the message for any other reason.

<a name="buttons-and-menus"></a>
## Buttons and menus

When someone clicks a button or picks from a menu, Slack sends a request to your application. Laravel Omega checks that Slack signed it, then queues the button's action, which can update the message or reply to the person who clicked.

<a name="receiving-interactions"></a>
### Receiving interactions

1. Add a route for `slack::interactions` to your `api` routes, which skip CSRF protection:

    ```rust
    use laravel::slack;

    pub fn routes(route: &mut Router) {
        route.post("/slack/interactions", slack::interactions);
    }
    ```

2. In your app's settings, open **Interactivity & Shortcuts** and turn on **Interactivity**. Set the **Request URL** to the route's URL, such as `https://example.com/api/slack/interactions`. If the page says **Socket Mode** is enabled, it has no Request URL field. Turn Socket Mode off under **Settings** first, because `slack::interactions` receives requests over HTTP.
3. Copy the **Signing Secret** from **Basic Information** into `SLACK_SIGNING_SECRET`.

`slack::interactions` refuses requests without a valid signature and requests more than five minutes old. Slack waits three seconds for an answer, so the handler queues each action and answers straight away. [Run a queue worker](queues.md#running-the-worker), or set `QUEUE_CONNECTION=sync` in development, which runs each action during the request. Link buttons send requests too. The handler answers them and does nothing else.

<a name="writing-actions"></a>
### Writing actions

An action is a serializable struct with `#[slack::action]` on the `impl` that holds its async `handle` method:

```rust
use laravel::container::Inject;
use laravel::slack::{self, Interaction};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub struct Refund {
    pub invoice_id: u64,
}

#[slack::action]
impl Refund {
    async fn handle(self, interaction: &Interaction, invoices: Inject<Invoices>, users: Inject<Users>) -> laravel::Result<()> {
        let Some(user) = users.find_by_slack_id(interaction.user_id()).await? else {
            return interaction.reply("Connect your Slack account to refund invoices.").await;
        };
        laravel::abort_unless(user.can_refund(), 403)?;

        invoices.refund(self.invoice_id).await?;

        interaction
            .update(slack::markdown!("Invoice #{} refunded by {}", self.invoice_id, slack::mention(interaction.user_id())))
            .await
    }
}
```

A button holds the action, and Slack sends it back with each click:

```rust
Button::action("Refund", Refund { invoice_id: 42 }).danger().confirm("Refund $1,200?")
```

`handle` takes `self`, and optionally an `&Interaction`, `Inject<T>` services, and `Section<T>` config sections. It returns `()` or `laravel::Result<()>`.

The action's fields travel inside the message. Keep them to IDs: a button holds at most 2,000 characters of the action's JSON, and a menu option 150. Slack signs each request, so nobody can change the fields. But anyone who can see the message can click it, so check in `handle` that the person who clicked may do what the action does. `interaction.user_id()` and `interaction.team_id()` identify them in Slack. `interaction.channel_id()` and `interaction.message_ts()` identify the message they clicked in.

The action runs in a [queued job](queues.md). `#[slack::action(..)]` takes the same options as [`#[job]`](queues.md#job-options), such as `queue = "slack"` and `tries = 3`. The action's name defaults to its type's path. Slack sends the name back with each click, so moving or renaming the type breaks the buttons in messages already sent, unless `name = ".."` keeps it. A click on such a button, or on a button whose action's fields no longer decode, logs a warning.

<a name="menus"></a>
### Menus

A `Select` lists options, each with an action of the same type. Picking one runs its action:

```rust
use laravel::slack::Select;

let priority = Select::new("Set priority")
    .option("Low", SetPriority { incident_id: 7, level: Level::Low })
    .option("High", SetPriority { incident_id: 7, level: Level::High });
```

| Element | Shows | The action reads |
| --- | --- | --- |
| `Select::new(placeholder)` | A menu of your options, up to 100 | The picked option's action |
| `Overflow::new()` | A "⋯" button that opens up to five options | The picked option's action |
| `UsersSelect::new(placeholder, action)` | A menu of the workspace's users | `interaction.selected_user()` |
| `ConversationsSelect::new(placeholder, action)` | A menu of channels and conversations | `interaction.selected_conversation()` |

Put menus in `actions`, or beside a section's text with `accessory`.

<a name="replying-to-the-user"></a>
### Replying to the user

`Interaction` replies through the URL that Slack sends with each click, so it needs no token:

| Method | Does |
| --- | --- |
| `reply(message)` | Posts a message that only the person who clicked can see |
| `update(message)` | Replaces the message that holds the button or menu |
| `delete()` | Deletes the message that holds the button or menu |

`reply` and `update` take a `slack::Message` or text. Slack accepts up to five replies to a click, within 30 minutes. To post later, send a notification.

<a name="testing"></a>
## Testing

`notification::fake()` records Slack messages with the rest of a notification. `message::<Slack>()` returns the message that was built:

```rust
use laravel::notification::{self, Slack};

let notifications = notification::fake();

app.post("/sites/1/deployments").await.assert_ok();

notifications.assert_sent_to_where::<Deployed>(&team, |sent| {
    sent.message::<Slack>().is_some_and(|message| message.text().contains("forge.test"))
});
```

The fake recognizes each team by its Slack route. A message over Slack's limits fails the test, as it would fail a real send. To check the JSON that Slack receives, fake the [HTTP client](http-client.md#testing) instead, and read the body of the request to `slack.com/api/chat.postMessage`.
