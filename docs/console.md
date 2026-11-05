# Console

- [Introduction](#introduction)
- [Serving your application](#serving-your-application)
    - [Stopping gracefully](#stopping-gracefully)
    - [Logging](#logging)
    - [Serving the application yourself](#serving-the-application-yourself)
- [Listing routes](#listing-routes)
- [Generating an encryption key](#generating-an-encryption-key)
- [Writing commands](#writing-commands)
    - [Arguments and options](#arguments-and-options)
    - [Command structs](#command-structs)
- [Registering commands](#registering-commands)
- [Writing output](#output-and-exit-status)
    - [Styled text](#inline-markup)
    - [Quiet and verbose output](#quiet-and-verbose-output)
    - [Exit status](#exit-status-and-write-failures)
- [Prompting for input](#interacting-with-users)
    - [Passwords and validation](#passwords-and-validation)
    - [Menus](#menus)
    - [Autocomplete and multiline answers](#autocomplete-and-multiline-answers)
    - [Running unattended](#running-unattended)
- [Showing progress](#showing-progress)
    - [Processing collections](#processing-collections)
    - [Running work with a spinner](#running-work-with-a-spinner)
- [Handling signals](#trapping-signals)
- [Background work](#background-work)
- [Testing commands](#testing-commands)

<a name="introduction"></a>
## Introduction

Your application's own binary is its console. A command you write sees the same configuration, services, and models as your routes, so a nightly import or a one-off cleanup takes a few lines of Rust. Run the binary without a command and it serves your application. Name a command and it runs that command instead:

```shell
cargo run                        # serve the application
cargo run -- route:list          # run a command
cargo run -- list                # list every command
cargo run -- help route:list     # show a command's help
```

The `--` passes the rest of the arguments to your application rather than to Cargo.

Every command boots your application and runs in an [application context](context.md), so `config`, `resolve`, and URL helpers work as they do in a handler. A command has no HTTP request, so it can't use the session or other request helpers.

<a name="serving-your-application"></a>
## Serving your application

The `serve` command runs when you don't name one. It serves your application on `127.0.0.1:8000` until you press Ctrl+C:

```shell
cargo run
cargo run -- serve --host=0.0.0.0 --port=8080
```

The host and port come from the `SERVER_HOST` and `SERVER_PORT` [environment variables](configuration.md#the-built-in-sections), and the options override them. In a container, listen on every interface with `SERVER_HOST=0.0.0.0`. On Laravel Cloud, the server listens on Cloud's `PORT` unless you set `SERVER_HOST` or `SERVER_PORT`.

<a name="stopping-gracefully"></a>
### Stopping gracefully

When the server receives Ctrl+C or `SIGTERM`, it stops accepting connections and gives requests in progress time to finish:

```text
● Stopping. Waiting up to 20s for requests in progress.
```

`SERVER_SHUTDOWN_TIMEOUT` sets how long the server waits, 20 seconds by default. At the deadline, unfinished handlers return `503`, and the server cuts off the rest. Keep this timeout below your process manager's grace period, so the application has time to stop itself.

[Event streams](responses.md#event-streams) end right away, and browsers reconnect to the new server. [Ticks](tasks.md#ticks) stop repeating, and the ones marked `run_on_shutdown` run once more after requests and [background work](tasks.md#managed-background-work) finish. Then the server closes your [database pools](database.md#laziness-and-dynamic-connections).

<a name="logging"></a>
### Logging

The server logs each request with its status and duration, along with any failures. `LOG_LEVEL` controls what's shown, and defaults to `info`:

```shell
LOG_LEVEL=debug cargo run
```

Every command installs your application's [logger](logging.md) first. If a log channel can't be written, such as a `daily` channel whose `storage/logs` directory isn't writable, the command exits and says why.

<a name="serving-the-application-yourself"></a>
### Serving the application yourself

To serve your application from your own `main`, for example alongside other services in one process, call `serve`. Unlike `Application::run`, it doesn't load `.env` into the process environment or install logging, though it still reads `.env` for your configuration:

```rust
#[tokio::main]
async fn main() -> std::io::Result<()> {
    app::create().serve("0.0.0.0:8080").await
}
```

You may also take the underlying Axum router and serve it yourself. Boot the application first, so its services are ready before the first request:

```rust
let app = app::create();
app.boot().await?;

let router = app.into_router();
```

When you serve the router yourself, shutdown is up to you too. Drain your own work, then call `DatabaseManager::shutdown()` to close the database pools.

<a name="listing-routes"></a>
## Listing routes

The `route:list` command lists every route your application defines, including the routes its packages add:

```shell
cargo run -- route:list
```

| Option | What it does |
| --- | --- |
| `-v` | Shows each route's middleware. |
| `-vv` | Shows full handler and middleware paths. |
| `--path=admin` | Lists only routes whose URI contains `admin`. |
| `--handler=users` | Lists only routes whose handler's path contains `users`. |
| `--json` | Prints the routes as JSON, for other tools to read. |

<a name="generating-an-encryption-key"></a>
## Generating an encryption key

The `key:generate` command sets `APP_KEY` in your `.env` file to a new, random [encryption key](encryption.md). If you don't have a `.env` file yet, it starts from your `.env.example`:

```shell
cargo run -- key:generate
```

If a key is already set, the command refuses to replace it, because everything encrypted with the old key, such as your users' sessions, would become unreadable. To replace it anyway, pass `--force`. To print a new key without writing it anywhere, pass `--show`.

<a name="writing-commands"></a>
## Writing commands

The skeleton keeps its commands in `src/console/`, one file per command. A command is an async function marked with `#[command]` and named as you'd type it. Its arguments are the command's input, which [clap](https://docs.rs/clap/latest/clap/_derive/) parses into typed values. This command emails a user:

```rust
use laravel::console::{Console, command};
use laravel::container::Inject;

/// Send a marketing email to a user.
#[command("mail:send")]
pub async fn send_email(
    /// The ID of the user to email.
    user: i64,
    /// The queue to send the email on.
    #[arg(long, default_value = "default")]
    queue: String,
    console: &mut Console,
    drip: Inject<DripEmailer>,
) -> laravel::Result<()> {
    drip.send(user, &queue).await?;

    console.success("Email sent.");

    Ok(())
}
```

Here, `DripEmailer` is a service of your own, [registered in the container](container.md). Besides its input, a command may take a `&mut Console` for output and prompts, services as `Inject<T>`, [config sections](configuration.md#your-own-config-sections) as `Section<T>`, and the `&Application`, in any order. These parameters aren't command-line arguments.

The function's doc comment becomes the command's description in `list` and `--help`, and each argument's doc comment describes that argument. Your application [finds the command](#registering-commands) on its own, so you may run it right away:

```shell
cargo run -- mail:send 42 --queue=high
cargo run -- mail:send --help
```

Define command functions at the top level of a module, not inside another function.

<a name="arguments-and-options"></a>
### Arguments and options

A plain argument, like `user`, is a positional argument. `#[arg(..)]` takes any of clap's [argument options](https://docs.rs/clap/latest/clap/_derive/#arg-attributes), such as `long` to make the argument an option, `short` for a short flag, and `default_value`. The argument's type decides how it appears on the command line:

| Type | On the command line |
| --- | --- |
| `i64`, `String`, `PathBuf`, and other parsed types | A required value |
| `Option<T>` | An optional value |
| `bool` with `#[arg(long)]` | A switch, such as `--force` |
| `Vec<T>` | A repeated value, such as `--cc a@example.com --cc b@example.com` |
| An enum deriving `clap::ValueEnum`, with `#[arg(value_enum)]` | One of its variants, listed in `--help` |
| A struct deriving `clap::Args`, with `#[command(flatten)]` | A group of options several commands share |

Options for the command itself, such as an alias, follow its name. Any of clap's [command options](https://docs.rs/clap/latest/clap/_derive/#command-attributes) work there:

```rust
#[command("mail:send", visible_alias = "mail")]
```

To derive clap's traits, import `clap` from `laravel::console`. You don't need your own clap dependency.

<a name="command-structs"></a>
### Command structs

A command may also be a struct that derives `clap::Parser`, with `#[command]` on the impl that holds its `handle` method. The struct's fields are the input, and `handle` takes the same parameters as a command function:

```rust
use laravel::console::{Console, clap};
use laravel::container::Inject;

/// Send a marketing email to a user.
#[derive(clap::Parser)]
#[command(name = "mail:send")]
pub struct SendEmail {
    /// The ID of the user to email.
    user: i64,

    /// The queue to send the email on.
    #[arg(long, default_value = "default")]
    queue: String,
}

#[laravel::console::command]
impl SendEmail {
    async fn handle(self, console: &mut Console, drip: Inject<DripEmailer>) -> laravel::Result<()> {
        drip.send(self.user, &self.queue).await?;

        console.success("Email sent.");

        Ok(())
    }
}
```

Unlike command functions, command structs need [registering](#registering-commands).

<a name="registering-commands"></a>
## Registering commands

Laravel Rust registers every `#[command]` function in your application's `app` crate for you. Put them in any module, as long as you declare it with `mod`.

Register [command structs](#command-structs) in `src/app.rs` with `add`:

```rust
Application::configure()
    .with_commands(|commands, _config| {
        commands.add::<SendEmail>();
    })
```

Registering a name again replaces the earlier command, so your application may replace a package's command or a framework command this way. Packages register their commands from their [service provider](packages.md#commands).

To run a command on a schedule, see [Task scheduling](scheduling.md).

<a name="output-and-exit-status"></a>
## Writing output

A command writes messages and results to separate streams, so its results stay clean when you pipe them to another program. Messages go to stderr, each with a colored marker:

```rust
console.info("Importing users...");
console.warn("Skipping a duplicate.");
console.error("Could not read users.csv.");
console.step("Installing dependencies...");
console.success("Imported.");
```

Results go to stdout. `line` writes a plain line, and `new_line` writes a blank one:

```rust
console.line("Import complete.");
console.new_line();
console.line("Next steps...");
```

`table` also writes to stdout, and wraps to the terminal's width. The header and each row are arrays of the same length:

```rust
console.table(["Name", "Email"], [["Taylor", "taylor@example.com"], ["Jess", "jess@example.com"]]);
```

To show a titled message on stderr, such as the next steps after an install, use `note`:

```rust
console.note("Next steps", "Review your configuration, then run the import.");
```

The console drops colors when output is redirected, when `NO_COLOR` is set, and in tests.

<a name="inline-markup"></a>
### Styled text

To style part of a line, write it with `markup`. Tags take `fg`, `bg`, and `options`, separated by semicolons, and `</>` closes a tag:

```rust
use laravel::console::escape_markup;

console.markup("<fg=black;bg=cyan> Notice </> <fg=emerald-400;options=bold>Ready</>");

let name = console.ask("What is your name?").await?;

console.markup(format!("<fg=sky-400>Hello, {}.</>", escape_markup(&name)));
```

Colors may be ANSI names such as `red`, Tailwind CSS shades such as `emerald-400`, or hex values such as `#ff8800`. Options are `bold`, `underscore`, `blink`, `reverse`, and `conceal`. Wrap text you didn't write, such as the answer above, in `escape_markup`, so a `<` in it isn't read as a tag. `line` never parses tags.

<a name="quiet-and-verbose-output"></a>
### Quiet and verbose output

Every command accepts the global `--quiet` (`-q`) and `--verbose` (`-v`) options:

```shell
cargo run -- users:import -v
cargo run -- users:import -vvv
cargo run -- users:import --quiet
```

Quiet mode shows only `console.error` and command failures. The verbose levels add detail lines, which you write with `verbose`, `very_verbose`, and `debug`. Each one shows only at its level or higher:

```rust
console.info("Importing users...");
console.verbose("Reading users.csv");
console.very_verbose("Checking each user record");
console.debug("Using the CSV importer");
```

| Option | Shows |
| --- | --- |
| `-q`, `--quiet` | Errors only |
| None | Ordinary messages and progress |
| `-v` | Also `verbose` lines |
| `-vv` | Also `very_verbose` lines |
| `-vvv` | Also `debug` lines |

When a detail is expensive to produce, check the level first:

```rust
if console.is_verbose() {
    let count = User::query().count().await?;

    console.verbose(format!("{count} users before the import"));
}
```

`is_very_verbose`, `is_debug`, and `is_quiet` check the other levels.

<a name="exit-status-and-write-failures"></a>
### Exit status

A command that returns `()` or `Ok(())` exits with status `0`. To choose another status, return a `u8` or `laravel::Result<u8>`. A command that returns an error, or panics, prints the error to stderr, reports it to your [exception handler](errors.md#reporting-errors), and exits with status `1`.

<a name="interacting-with-users"></a>
## Prompting for input

Your commands may ask the person running them for input. `ask` asks a question, `password` asks for hidden input, and `confirm` asks a yes-or-no question. This command creates a user from the answers:

```rust
use laravel::console::{Console, command};
use laravel::hash;
use laravel::model::create;

/// Create a user.
#[command("user:create")]
pub async fn create_user(console: &mut Console) -> laravel::Result<()> {
    let name = console.ask("What is the user's name?").required(true).await?;
    let email = console.ask("What is their email address?").required(true).await?;
    let password = console.password("Choose a password").required(true).await?;

    if !console.confirm("Create the user?").default(true).await? {
        return Ok(());
    }

    let password = hash::make(&password).await?;

    create!(User { name: &name, email: &email, password }).await?;

    console.success("User created.");

    Ok(())
}
```

`ask` and `password` return a `String`, and `confirm` returns a `bool`. A prompt may have a `default`, which the user accepts by pressing Enter:

```rust
let queue = console.ask("Which queue?").default("default").await?;
```

Prompts write to stderr, so stdout stays free for results. When the user presses Ctrl+C, the prompt returns `PromptError::Cancelled`. If you pass that error on with `?`, the command exits with status `130` without reporting a failure.

> [!WARNING]
> Always await a prompt until it finishes. If you drop a prompt early, such as with `tokio::time::timeout`, the terminal keeps waiting for input.

<a name="passwords-and-validation"></a>
### Passwords and validation

`required(true)` rejects an empty answer. For other checks, add a `validate` callback, which returns an error message to show the user:

```rust
let email = console.ask("What is their email address?")
    .placeholder("you@example.com")
    .required(true)
    .validate(|email: &String| {
        if email.contains('@') { Ok(()) } else { Err("Enter an email address.") }
    })
    .await?;

let password = console.password("Choose a password")
    .required(true)
    .validate(|password: &String| {
        if password.len() >= 8 { Ok(()) } else { Err("Use at least eight characters.") }
    })
    .await?;
```

On a terminal, the user corrects the answer and tries again. Validation callbacks can't be async, so resolve any services they need before you ask. `placeholder` shows a hint in the empty field without making it the default.

<a name="menus"></a>
### Menus

`choice` shows a menu that the user picks from with the arrow keys, and `multiselect` lets them pick several with the space bar. With string options, `choice` returns a `String` and `multiselect` returns a `Vec<String>`:

```rust
let queue = console.choice("Which queue?", ["default", "high"]).default("default").await?;

let roles = console.multiselect("Which roles?", ["admin", "editor", "viewer"])
    .default(["editor"])
    .await?;
```

A default is one of the options, not an index. Add `.searchable()` to either menu to filter the options as the user types, and `.required(true)` to require at least one selection from a `multiselect`.

When an option's label should differ from the value you get back, pass `Choice` options. Each one may also carry a hint. A `Choice` keeps its value's type, so a menu may return your own enum:

```rust
use laravel::console::Choice;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Environment {
    Production,
    Staging,
}

let environment = console.choice("Which environment?", [
    Choice::new(Environment::Production, "Production").hint("Live customer traffic"),
    Choice::new(Environment::Staging, "Staging").hint("Testing environment"),
])
    .default(Environment::Staging)
    .await?;
```

Defaults, validation, and test answers all use the values, never the labels.

<a name="autocomplete-and-multiline-answers"></a>
### Autocomplete and multiline answers

`ask` may suggest answers as the user types, from a list or from a closure that receives what they've typed so far:

```rust
let language = console.ask("Which language?")
    .autocomplete(["Rust", "Go", "TypeScript"])
    .await?;

let emails = User::query().pluck(User::email).await?;

let email = console.ask("Which user?")
    .autocomplete(move |input: &str| {
        emails.iter().filter(|email| email.starts_with(input)).cloned().collect()
    })
    .await?;
```

Suggestions don't restrict the answer, so add validation if the answer must be one of them. The closure runs on every keystroke, so keep it fast.

For a longer answer, add `multiline`. Enter inserts a newline, then **Escape** previews the answer and **Enter** submits it:

```rust
let description = console.ask("Describe your project").multiline().await?;
```

<a name="running-unattended"></a>
### Running unattended

Pass `--no-interaction`, or `-n`, to answer every prompt with its default, such as when a deploy script runs your command. The console does the same when no one is at a terminal to answer. Every prompt needs a `.default(..)` in this mode, including confirmations. Otherwise, the command fails with `PromptError::NonInteractive`.

Quiet mode doesn't skip prompts, so pass both options for unattended runs:

```shell
cargo run -- user:create --quiet --no-interaction
```

<a name="showing-progress"></a>
## Showing progress

For long-running work, show a progress bar when you know how much is left, or a spinner when you don't. This command emails every user, advancing the bar after each one:

```rust
use laravel::console::{Console, command};
use laravel::container::Inject;

/// Send a marketing email to every user.
#[command("mail:send-all")]
pub async fn send_all(console: &mut Console, drip: Inject<DripEmailer>) -> laravel::Result<()> {
    let users = User::all().await?;
    let mut progress = console.progress(users.len() as u64, "Sending emails...")?;

    for user in users {
        drip.send(user.id, "default").await?;
        progress.advance(1);
    }

    progress.finish("Emails sent.")?;

    Ok(())
}
```

A spinner works the same way, without a total:

```rust
let spinner = console.spinner("Loading users...")?;

let users = User::all().await?;

spinner.finish("Users loaded.")?;
```

`message` changes a display's label, and `hint` shows subdued text below it. End a display with `finish`, `cancel`, or `fail`. These change only what's shown. To set the exit status, return a status or an error from your command.

A progress display borrows the console until it ends, so finish your prompts first. If the command returns an error before the display ends, the display shows that it was cancelled. Without a terminal, progress prints plain start and finish lines.

<a name="processing-collections"></a>
### Processing collections

`progress_each` runs a callback for each item in a collection, and advances the bar after each one. It returns the callbacks' results, in order. This loop does the same work as `mail:send-all` above:

```rust
let users = User::all().await?;

let sent = console.progress_each("Sending emails", users, async |user, mut progress| {
    progress.message(format!("Emailing {}", user.email));

    drip.send(user.id, "default").await
}).await?;
```

The collection must know its length, such as a `Vec`, an array, or a range. The first error stops the loop, and `progress_each` returns it.

<a name="running-work-with-a-spinner"></a>
### Running work with a spinner

`spin` shows a spinner while an async closure runs, and returns the closure's result:

```rust
let users = console.spin("Loading users...", async || User::all().await).await?;
```

If the closure fails, the spinner shows the failure, and `spin` returns the error.

To show several bars and spinners at once, under one heading, use `progress_group`.

<a name="trapping-signals"></a>
## Handling signals

The operating system sends your command a signal when someone presses Ctrl+C, or when a process manager asks it to stop with `SIGTERM`. By default, the command stops at once. To finish the current piece of work first, `trap` the signal and stop on your own terms:

```rust
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use laravel::console::{Console, Signal, command};
use laravel::container::Inject;

/// Process pending imports until stopped.
#[command("imports:work")]
pub async fn work(console: &mut Console, imports: Inject<ImportQueue>) -> laravel::Result<()> {
    let stopping = Arc::new(AtomicBool::new(false));
    let stop = Arc::clone(&stopping);

    console.trap([Signal::Interrupt, Signal::Terminate], move |_| stop.store(true, Ordering::Relaxed))?;

    while !stopping.load(Ordering::Relaxed) {
        imports.process_next().await?;
    }

    console.info("Stopped cleanly.");

    Ok(())
}
```

Here, `ImportQueue` is a service of your own. The callback runs between awaits, so keep it short: set a flag, then do the cleanup in the command. A trapped signal doesn't stop the command or set its exit status. Returning `Ok(())` is a successful stop, and returning `PromptError::Cancelled` exits with status `130`.

`Signal::Interrupt` is Ctrl+C on every platform. On Unix, you may also trap `Terminate`, `Hangup`, `Quit`, `User1`, and `User2`. A [command struct](#command-structs) calls `self.trap`, with the `Command` trait imported.

To stop waiting on a single piece of work instead, `select!` on `console.shutdown()`, which completes on Ctrl+C or `SIGTERM`.

<a name="background-work"></a>
## Background work

A command, or a [scheduled callback](scheduling.md), may start [background work](tasks.md#managed-background-work) with `task::background` or `event::dispatch_background`. When the command finishes, the application waits for that work before the process exits:

```rust
use laravel::console::{Console, command};
use laravel::container::Inject;
use laravel::task;

/// Import users from the CRM.
#[command("users:import")]
pub async fn import_users(console: &mut Console, crm: Inject<Crm>) -> laravel::Result<()> {
    let imported = crm.import_users().await?;

    task::background(async move { crm.notify_admins(imported).await })?;

    console.success("Imported.");

    Ok(())
}
```

Here, `Crm` is a service of your own. The wait lasts up to `SERVER_SHUTDOWN_TIMEOUT`, 20 seconds by default, and Ctrl+C or `SIGTERM` during the wait cuts it short. Background failures go to your [exception handler](errors.md#reporting-errors), but don't change the command's exit status.

<a name="testing-commands"></a>
## Testing commands

To run a command in a test, call `command` with the command line, as you'd type it after `cargo run --`:

```rust
use laravel::testing::prelude::*;

#[laravel::test]
async fn it_sends_the_email(app: Application) {
    app.command("mail:send 42 --queue=high")
        .await
        .assert_successful()
        .assert_error_output_contains("Email sent.");
}
```

The command runs in the test's process, and the result captures stdout and stderr separately. `line` and tables go to stdout, so check them with `assert_output_contains`. Messages, notes, and progress go to stderr, so check them with `assert_error_output_contains`. `assert_exit_code` and `assert_failed` check the exit status.

The test splits the command line as a shell would, without running one. To pass exact arguments, use `command_args(["mail:send", "42", "--queue=high"])`.

To answer prompts, script the answers before you await the command. The answers must match the questions, in the order the command asks them:

```rust
#[laravel::test]
async fn it_creates_a_user(app: Application) {
    app.command("user:create")
        .expects_question("What is the user's name?", "Taylor")
        .expects_question("What is their email address?", "taylor@example.com")
        .expects_password("Choose a password", "secret-password")
        .expects_confirmation("Create the user?", true)
        .await
        .assert_successful();
}
```

Use `expects_choice` and `expects_multiselect` for menus, with the menu's values, such as `Environment::Staging`. The test fails on an unanswered expectation, a prompt you didn't expect, or an answer that fails validation. A prompt without a scripted answer uses its default.

To test a trap, send a simulated signal with `sends_signal`:

```rust
use laravel::console::Signal;

app.command("imports:work")
    .sends_signal(Signal::Interrupt)
    .await
    .assert_successful();
```

Tests don't wait for a command's [background work](#background-work).

> [!WARNING]
> Commands do their real work in tests. `key:generate` without `--show` writes the `.env` file in the working directory, for example. `serve` can't run in a test, so test your routes with [HTTP tests](testing.md#making-requests) instead.
