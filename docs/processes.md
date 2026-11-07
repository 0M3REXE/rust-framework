# Processes

- [Introduction](#introduction)
- [Running processes](#running-processes)
    - [Failed processes](#failed-processes)
- [Process options](#process-options)
    - [Working directory](#working-directory)
    - [Timeouts](#timeouts)
    - [Environment variables](#environment-variables)
    - [Input](#input)
    - [Shell commands](#shell-commands)
- [Process output](#process-output)
- [Starting processes](#starting-processes)
    - [Reading output as it arrives](#reading-output-as-it-arrives)
    - [Waiting for output](#waiting-for-output)
    - [Signals and stopping](#signals-and-stopping)
- [Concurrent processes](#concurrent-processes)
- [Testing](#testing)
    - [Faking results](#faking-results)
    - [Faking failures](#faking-failures)
    - [Preventing stray processes](#preventing-stray-processes)
    - [Available assertions](#available-assertions)

<a name="introduction"></a>
## Introduction

Sometimes your application needs to run another program, such as `git`, `ffmpeg`, or a build script. `laravel::process` runs it and hands back its output and exit code. It takes care of timeouts, of feeding input while reading output, and of stopping the program when the request that started it goes away. In your tests, you may fake processes instead of running them.

<a name="running-processes"></a>
## Running processes

`process::run` runs a command and waits for it to finish. A command is a list of arguments, which the program receives exactly as written, without a shell:

```rust
use laravel::process;

let result = process::run(["ls", "-la"]).await?;

println!("{}", result.output());
```

The result describes what happened:

```rust
result.command();       // "ls -la"
result.successful();    // exited with code 0
result.failed();        // exited with another code, or was killed
result.exit_code();     // Some(0), or None when killed
result.output();        // standard output, as text
result.error_output();  // standard error, as text
result.see_in_output("Cargo.toml");
result.see_in_error_output("warning");
```

When a program writes binary data, read it with `output_bytes()` and `error_output_bytes()`.

<a name="failed-processes"></a>
### Failed processes

A non-zero exit code is a result, not an error. `grep` exits with `1` when nothing matches, for example. When a failure should stop your code, chain `ensure_successful`. It returns the result when the process succeeded, and a `ProcessFailed` error when it didn't:

```rust
use laravel::process;

let result = process::run(["git", "pull"]).await?.ensure_successful()?;
```

The error's message names the command and exit code, followed by the end of its output. Returned from a handler, it responds with a `500`. To handle it yourself, check for it with `error.is::<ProcessFailed>()`.

`run` itself fails when the program can't start, such as when it isn't installed, and when the process [times out](#timeouts).

<a name="process-options"></a>
## Process options

To change how a command runs, build a `Process`, chain its options, then call `run`:

```rust
use laravel::prelude::*;
use laravel::process::Process;

let result = Process::new(["bash", "import.sh"])
    .path("scripts")
    .timeout(2.minutes())
    .env("IMPORT_PATH", "storage/imports")
    .run()
    .await?;
```

<a name="working-directory"></a>
### Working directory

Processes start in your application's base path, wherever you started the application. `path` picks another directory, relative to the base path.

<a name="timeouts"></a>
### Timeouts

Laravel Rust stops a process that runs longer than 60 seconds, and `run` returns a `ProcessTimedOut` error. Change the limit with `timeout`, or remove it with `forever()`. `idle_timeout` stops a process that goes too long without writing anything:

```rust
use laravel::prelude::*;
use laravel::process::Process;

Process::new(["bash", "import.sh"])
    .timeout(10.minutes())
    .idle_timeout(30.seconds())
    .run()
    .await?;
```

The error's `result()` holds what the process wrote before it stopped, and `is_idle()` tells you which limit it hit.

<a name="environment-variables"></a>
### Environment variables

Processes inherit your application's environment, including the values from your `.env` file. `env` and `envs` add variables, and `env_remove` removes an inherited one:

```rust
use laravel::process::Process;

Process::new(["bash", "import.sh"])
    .env("IMPORT_PATH", "storage/imports")
    .envs([("BATCH_SIZE", "500"), ("DRY_RUN", "1")])
    .env_remove("AWS_SECRET_ACCESS_KEY")
    .run()
    .await?;
```

When you run a program you don't fully trust, keep secrets such as `APP_KEY` away from it. `without_inheriting_env()` gives the process only the variables you set. Most programs need a `PATH`, so set that too:

```rust
Process::new(["node", "render.js"])
    .without_inheriting_env()
    .env("NODE_ENV", "production")
    .env("PATH", "/usr/local/bin:/usr/bin:/bin")
    .run()
    .await?;
```

<a name="input"></a>
### Input

`input` writes to the process's standard input, then closes it:

```rust
use laravel::process::Process;

let result = Process::new(["wc", "-l"]).input("Taylor\nAbigail\n").run().await?;
```

Without `input`, the process's standard input is empty.

<a name="shell-commands"></a>
### Shell commands

When you need pipes, redirects, or globs, `Process::shell` runs a command line with the system's shell, `sh -c` on Unix and `cmd /C` on Windows:

```rust
use laravel::process::Process;

let result = Process::shell("cat storage/logs/*.log | grep -c ERROR").run().await?;
```

> [!WARNING]
> Never build a shell command from user input. `format!("convert {name} out.png")` lets a crafted file name run commands of its own. Pass user input to `Process::new` as an argument instead, where it's always exactly one argument, whatever it contains.

<a name="process-output"></a>
## Process output

To act on output while the process runs, such as to show a build's progress in a [console command](console.md), pass a callback to `on_output`. It receives each chunk of standard output and standard error as it arrives:

```rust
use laravel::process::{OutputKind, Process};

Process::new(["npm", "run", "build"])
    .on_output(|output| match output.kind() {
        OutputKind::Stdout => print!("{}", output.text()),
        OutputKind::Stderr => eprint!("{}", output.text()),
    })
    .run()
    .await?;
```

A chunk is whatever the process wrote at once. It may hold part of a line or several lines, and that can change from run to run, so don't treat a chunk as a line. To work with lines, collect the text and split it yourself.

When a process writes more output than you want to keep in memory, `quietly` leaves it out of the result. `on_output` still receives all of it.

<a name="starting-processes"></a>
## Starting processes

`start` starts a process and returns a `RunningProcess` right away, so your code may carry on while the process runs. When you need the result, call `wait`:

```rust
use laravel::process::Process;

let import = Process::new(["bash", "import.sh"]).forever().start()?;

// Do other work while the import runs...

let result = import.wait().await?.ensure_successful()?;
```

`id()` returns the operating system's process ID, and `running()` tells you whether the process is still running.

<a name="reading-output-as-it-arrives"></a>
### Reading output as it arrives

`chunks` returns the process's output as a stream, from the moment the process started. The stream ends when the process closes its output. This writes an import's output to a log file as it arrives:

```rust
use laravel::process::Process;
use laravel::stream::StreamExt;
use tokio::io::AsyncWriteExt;

let mut import = Process::new(["bash", "import.sh"]).forever().start()?;
let mut log = tokio::fs::File::create("storage/logs/import.log").await?;
let mut chunks = import.chunks();

while let Some(output) = chunks.next().await {
    log.write_all(output.bytes()).await?;
}

let result = import.wait().await?;
```

You may take the `chunks` stream only once. To react to something else while you read, such as a request to cancel, read the stream inside [`task::select!`](tasks.md#running-operations-concurrently).

<a name="waiting-for-output"></a>
### Waiting for output

`wait_until` reads chunks until one matches, such as the chunk where a server says it's ready. It returns `true` when a chunk matches, or `false` if the output ends first:

```rust
use laravel::process::Process;

let mut server = Process::new(["node", "bootstrap/ssr/app.js"]).forever().start()?;

if !server.wait_until(|output| output.text().contains("Listening")).await {
    server.wait().await?.ensure_successful()?;
}
```

Match on short text, which is least likely to be split across two chunks.

<a name="signals-and-stopping"></a>
### Signals and stopping

To stop a process gracefully, call `stop` with a grace period. On Unix, `stop` sends the process `Signal::Terminate` so it can clean up, and kills it if it's still running when the grace period ends. On Windows, it kills the process at once. Like `wait`, `stop` returns the result:

```rust
use laravel::prelude::*;
use laravel::process::Process;

let server = Process::new(["node", "bootstrap/ssr/app.js"]).forever().start()?;

// ...

let result = server.stop(10.seconds()).await?;
```

On Unix, `signal` sends any [`Signal`](console.md#trapping-signals) to the process:

```rust
use laravel::console::Signal;

server.signal(Signal::User2)?;
```

Dropping a `RunningProcess` kills the process. So does dropping a `run`, `wait`, or `stop` that hasn't finished, such as when a client disconnects mid-request. On Unix, stopping a process also stops the programs it started, such as the programs a shell command runs.

<a name="concurrent-processes"></a>
## Concurrent processes

To run several processes at once and wait for all of them, use [`task::try_join!`](tasks.md#concurrent-operations):

```rust
use laravel::process;
use laravel::task;

let (images, videos) = task::try_join!(
    process::run(["optimize", "images"]),
    process::run(["optimize", "videos"]),
)?;
```

<a name="testing"></a>
<a name="fake-lifetime"></a>
## Testing

`process::fake()` records processes instead of running them. Every process gets an empty, successful result unless you give it another:

```rust
use laravel::process;
use laravel::testing::prelude::*;

#[laravel::test]
async fn importing_runs_the_script(app: Application) {
    let processes = process::fake();

    app.post("/imports").await.assert_ok();

    processes.assert_ran("bash import.sh");
}
```

Keep the handle that `process::fake()` returns alive while you exercise your application. Once you drop it, processes run for real again. Each test's fake covers only its own application, so tests that run at the same time never share one.

> [!NOTE]
> The [scheduler](scheduling.md) runs `exec` and `shell` tasks without `laravel::process`, so a process fake doesn't cover them.

<a name="faking-results"></a>
### Faking results

`with` fakes the commands that match a pattern, where `*` matches anything. A pattern matches the command line, such as `git status` for `["git", "status"]`, and the first matching pattern wins. Pass `with` a string of output, a `process::result()`, a `process::sequence` of results for successive runs, or a closure:

```rust
use laravel::process::{self, Invocation};

let processes = process::fake()
    .with("git rev-parse *", "a1b2c3\n")
    .with("bash import.sh", process::result().output("Importing...\n").error_output("No such file\n").exit_code(1))
    .with("ls *", process::sequence(["first\n", "second\n"]))
    .with("wc -l", |process: &Invocation| {
        let lines = process.input().unwrap_or_default().split(|byte| *byte == b'\n').count();

        process::result().output(format!("{lines}\n"))
    });
```

A faked failure behaves like a real one: the result's `failed()` is `true`, and `ensure_successful` returns a `ProcessFailed` error. Once a sequence runs out, the next run fails. Faked output reaches `on_output` and `chunks` one line at a time, so your tests see the same chunks every time.

<a name="faking-failures"></a>
### Faking failures

To test a process that fails to run, use `timed_out` or `failed_to_start`. `timed_out` makes the run fail with `ProcessTimedOut`. `failed_to_start` makes it fail with the `io::Error` a missing program would cause:

```rust
use std::io;

use laravel::process;

let processes = process::fake()
    .with("ffmpeg *", process::result().output("frame=120\n").timed_out())
    .with("convert *", process::result().failed_to_start(io::ErrorKind::NotFound))
    .with("rsync *", process::sequence([process::result().timed_out(), process::result()]));
```

A sequence, as with `rsync` above, lets you test code that retries.

<a name="preventing-stray-processes"></a>
### Preventing stray processes

To make sure nothing runs that you didn't expect, call `prevent_stray_processes`. A process that no pattern matches then fails, instead of succeeding with no output:

```rust
use laravel::process;

let processes = process::fake().with("git *", "").prevent_stray_processes();
```

<a name="available-assertions"></a>
### Available assertions

These assertions match exact command lines, and you may chain them:

```rust
use laravel::prelude::*;
use laravel::process;

let processes = process::fake();

// Exercise your application...

processes
    .assert_ran("git pull")
    .assert_ran_times("git pull", 1)
    .assert_not_ran("git push")
    .assert_ran_in_order(["git pull", "bash import.sh"])
    .assert_ran_where(|process| {
        process.command() == "bash import.sh" && process.timeout() == Some(5.minutes().into())
    });

processes.assert_nothing_ran();
```

The `Invocation` that `assert_ran_where` receives has the process's `command`, `program`, `arguments`, `path`, `timeout`, `env` variables, and `input`. `timeout` returns an `Option`, so compare it with `Some(..)` and convert your span with `into`, as above.

A command line quotes an argument that contains spaces, as in `convert 'my photo.png' out.png`. To check arguments exactly as your code passed them, compare `program` and `arguments`:

```rust
processes.assert_ran_where(|process| {
    process.program() == "convert" && process.arguments() == ["my photo.png", "out.png"]
});
```
