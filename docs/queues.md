# Queues

- [Introduction](#introduction)
- [Configuration](#configuration)
    - [Drivers](#drivers)
    - [The jobs table](#the-jobs-table)
- [Creating jobs](#creating-jobs)
    - [Job options](#job-options)
    - [Job names](#job-names)
- [Dispatching jobs](#dispatching-jobs)
    - [Connections, queues, and delays](#connections-queues-and-delays)
    - [Database transactions](#database-transactions)
    - [Running a job straight away](#running-a-job-straight-away)
- [Inside a job](#inside-a-job)
    - [Releasing, deleting, and failing](#releasing-deleting-and-failing)
    - [Handling failures](#handling-failures)
- [Testing](#testing)
    - [Faking the queue](#faking-the-queue)
    - [Testing a job](#testing-a-job)
- [Current scope](#current-scope)

<a name="introduction"></a>
## Introduction

Some work is too slow to do while a user waits for a response, like transcoding an uploaded podcast or sending a batch of emails. Queues let you hand that work off as a job, which a worker runs later.

In Laravel Omega, a job is a plain struct whose fields are the job's data, with an async `handle` method that does the work. Marking the struct's `impl` with `#[job]` lets you dispatch it:

```rust
ProcessPodcast { podcast_id: podcast.id }.dispatch().await?;
```

A job is stored as JSON until it runs, so it carries IDs and other plain data rather than connections or open files.

<a name="configuration"></a>
## Configuration

The queue's configuration names the default connection and the connections themselves. Each connection uses a driver, and you set the defaults with these environment variables:

| Field | Variable | Default |
| --- | --- | --- |
| `default` | `QUEUE_CONNECTION` | `database` |
| `connections["database"]` connection | `DB_QUEUE_CONNECTION` | the default database connection |
| `connections["database"]` table | `DB_QUEUE_TABLE` | `jobs` |
| `connections["database"]` queue | `DB_QUEUE` | `default` |

Laravel Omega defines `database`, `sync`, and `null` connections by default. As with [cache stores](cache.md#configuration), you choose the names, and several connections can use the same driver with different settings. The skeleton defines its connections in `src/config/queue.rs`, where you can add your own:

```rust
use laravel::config::Env;
use laravel::config::queue::{ConnectionConfig, DatabaseQueue, Queue};

pub fn config(env: &Env) -> Queue {
    let mut queue = Queue::from_env(env);

    queue.add_connection("database", DatabaseQueue::from_env(env));
    queue.add_connection("sync", ConnectionConfig::Sync);
    queue.add_connection("null", ConnectionConfig::Null);

    queue.add_connection("reports", DatabaseQueue::new().connection("reporting").table("report_jobs").queue("reports"));

    queue
}
```

`DatabaseQueue::new()` uses the default database connection, the `jobs` table, and the `default` queue. The `connection`, `table`, and `queue` methods change these settings, and `DatabaseQueue::from_env` reads them from the `DB_QUEUE_*` variables above. `add_connection` replaces any connection with the same name.

> [!NOTE]
> The default connection must exist, and a database connection's table can contain only letters, digits, underscores, and a schema qualifier. Otherwise, the application stops before it serves a request or runs a command. Connections don't open their backend until a job is pushed, so an unreachable database never stops the application from booting.

<a name="drivers"></a>
### Drivers

| Driver | Keeps jobs |
| --- | --- |
| `database` | In a table, through a [database connection](database.md), for a worker to run. Every process and server that uses the table shares the jobs. |
| `sync` | Nowhere. Each job runs as it's dispatched, in the dispatching process, and its error is returned from the dispatch. |
| `null` | Nowhere. Each job is discarded. |

The `database` driver needs one of the [database driver features](database.md#drivers); without one, dispatching to it returns an error that names them.

The `sync` connection is handy for tests and local development, since jobs run without a worker. To turn queued work off, set `queue.default = String::from("null")` in your config file. `QUEUE_CONNECTION=null` doesn't work, because `null` counts as an unset value for every environment variable.

<a name="the-jobs-table"></a>
### The jobs table

The `database` driver needs a table, and Laravel Omega doesn't create it for you. Create the table with the schema for your database. If you changed `DB_QUEUE_TABLE`, use your table name:

```sql
-- SQLite
CREATE TABLE jobs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    queue VARCHAR(255) NOT NULL,
    payload TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    failures INTEGER NOT NULL DEFAULT 0,
    reserved_at BIGINT,
    available_at BIGINT NOT NULL,
    created_at BIGINT NOT NULL
);
CREATE INDEX jobs_queue_index ON jobs (queue);
```

```sql
-- PostgreSQL
CREATE TABLE jobs (
    id BIGSERIAL PRIMARY KEY,
    queue VARCHAR(255) NOT NULL,
    payload TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    failures INTEGER NOT NULL DEFAULT 0,
    reserved_at BIGINT,
    available_at BIGINT NOT NULL,
    created_at BIGINT NOT NULL
);
CREATE INDEX jobs_queue_index ON jobs (queue);
```

```sql
-- MySQL and MariaDB
CREATE TABLE jobs (
    id BIGINT UNSIGNED AUTO_INCREMENT PRIMARY KEY,
    queue VARCHAR(255) NOT NULL,
    payload LONGTEXT NOT NULL,
    attempts INT UNSIGNED NOT NULL DEFAULT 0,
    failures INT UNSIGNED NOT NULL DEFAULT 0,
    reserved_at BIGINT UNSIGNED NULL,
    available_at BIGINT UNSIGNED NOT NULL,
    created_at BIGINT UNSIGNED NOT NULL,
    INDEX jobs_queue_index (queue)
);
```

Times are Unix timestamps in seconds, on the application's clock, so [time travel](testing.md#time-travel) in tests moves them too. A connection without its own database `connection` uses whichever connection is the default when the job is pushed, so a scoped default from [`db::using_connection`](database.md#scoped-default-connections) applies to it.

<a name="creating-jobs"></a>
## Creating jobs

A job is a struct that derives Serde's `Serialize` and `Deserialize`, with `#[job]` on the `impl` that holds its `handle` method:

```rust
use laravel::container::Inject;
use laravel::queue::job;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub struct ProcessPodcast {
    pub podcast_id: i64,
}

#[job]
impl ProcessPodcast {
    async fn handle(self, audio: Inject<AudioProcessor>) -> laravel::Result<()> {
        audio.process(self.podcast_id).await
    }
}
```

`handle` consumes the job and returns `()` or `laravel::Result<()>`. Besides `self`, it can take [services](container.md) as `Inject<T>`, [config sections](configuration.md#your-own-config-sections) as `Section<T>`, and an [`&Attempt`](#inside-a-job), in any order. The job's data belongs in its fields, so other arguments are a compile error. If a service isn't registered, the job fails with an error that names it.

Each job runs in its own fresh [application context](context.md), as a scheduled task does, so `config`, `resolve`, URLs, and `once` all work, with no HTTP request or session. The context starts with the [context values](context.md) of the code that dispatched the job, and the job's log lines carry a `job` span with its ID, name, connection, queue, and attempt number.

Put jobs in any module, such as `src/jobs/`, as long as the module is compiled. There's nothing to register. Jobs can't be generic, and the struct's `impl` can't be a trait impl.

<a name="job-options"></a>
### Job options

`#[job]` takes options for the job's queue and how it's retried:

```rust
use laravel::time::ToSpan;

#[job(queue = "podcasts", tries = 3, backoff = [10.seconds(), 1.minutes()], timeout = 2.minutes(), retry_for = 1.hours())]
impl ProcessPodcast {
    // ...
}
```

| Option | Meaning |
| --- | --- |
| `queue = "podcasts"` | The queue the job joins, unless its dispatch names another. Otherwise, it joins the connection's default queue |
| `tries = 3` | How many failed attempts the job gets before it fails for good |
| `backoff = 30.seconds()` | How long to wait before each retry. A list, such as `[10.seconds(), 1.minutes()]`, gives each retry its own wait, and the last one repeats |
| `timeout = 2.minutes()` | How long one attempt may run |
| `retry_for = 1.hours()` | How long after its dispatch the job may keep being retried |
| `name = "podcasts.process"` | The name the job is stored under. See [Job names](#job-names) |

Durations are spans, written with `ToSpan`, which the attribute imports for you, or any other duration. A job's options are part of its type, not the stored job, so changing them applies to jobs that are already queued. `ProcessPodcast::options()` returns them, which is useful in tests.

<a name="job-names"></a>
### Job names

The queue stores each job under a name, and finds the job's type by that name when it runs. The name is the type's path, such as `app::jobs::ProcessPodcast`, so moving or renaming the type would leave jobs that are already queued without a type to run. To keep a job's name stable, give it one:

```rust
#[job(name = "podcasts.process")]
impl ProcessPodcast {
    // ...
}
```

Names must be unique. If two jobs, including jobs from packages, share a name, the application doesn't start.

Adding a field to a job that's already queued works the same way as any other Serde change. Jobs queued before the change don't have the new field, so give it a default with `#[serde(default)]`.

<a name="dispatching-jobs"></a>
## Dispatching jobs

`#[job]` gives the job a `dispatch` method. Await it to push the job to the default connection:

```rust
ProcessPodcast { podcast_id: podcast.id }.dispatch().await?;
```

Awaiting returns the job's `JobId`, a unique, time-ordered UUID. Dispatch from a handler, a command, a scheduled callback, a listener, or another job. Outside of those, dispatch inside an [application scope](context.md). For types without the attribute's methods, `laravel::queue::dispatch(job)` does the same.

Dispatching fails when the connection isn't defined, the job can't be serialized, or the connection can't take it, such as when the jobs table is missing.

<a name="connections-queues-and-delays"></a>
### Connections, queues, and delays

Before you await the dispatch, you can choose where the job goes and when it may run:

```rust
use laravel::time::ToSpan;

ProcessPodcast { podcast_id }
    .dispatch()
    .on_connection("database")
    .on_queue("podcasts")
    .delay(10.minutes())
    .await?;
```

`on_queue` overrides the job's `queue` option, which overrides the connection's default queue. `delay` takes a span or duration, or a `Timestamp` or `Zoned` to wait until. The `sync` connection runs jobs straight away, whatever their delay.

<a name="database-transactions"></a>
### Database transactions

A job dispatched inside a [database transaction](database.md#transactions) waits for the transaction to commit, and is discarded if the transaction rolls back. A worker never sees a job for data that isn't committed:

```rust
connection.transaction(async |tx| {
    let podcast = tx.query("INSERT INTO podcasts (title) VALUES (?)").bind(title).insert().await?;
    ProcessPodcast { podcast_id: podcast.last_insert_rowid() }.dispatch().await?;
    Ok(())
}).await?;
```

Inside the transaction, `dispatch` returns as soon as it holds the job, and returns the job's ID. Held jobs follow the rules for [after-commit work](database.md#after-commit-work-from-business-logic): if pushing one fails after the commit, the transaction helper returns an `AfterCommitError`, and the data stays committed. On the `sync` connection, the job runs once the transaction commits.

<a name="running-a-job-straight-away"></a>
### Running a job straight away

To run a job now, in the current process, call `dispatch_sync`:

```rust
ProcessPodcast { podcast_id }.dispatch_sync().await?;
```

The job runs as a worker would run it, in a fresh context with your context's values, and its error is returned to you. If it fails, its [`failed` hook](#handling-failures) runs first. Unlike `dispatch`, it doesn't wait for a database transaction to commit. The job's queries run outside the transaction, so they can't see its uncommitted data.

<a name="inside-a-job"></a>
## Inside a job

A job's `handle` can take an `&Attempt`, which describes the current run:

```rust
use laravel::queue::Attempt;

#[job]
impl ProcessPodcast {
    async fn handle(self, attempt: &Attempt) -> laravel::Result<()> {
        tracing::info!(id = %attempt.id(), number = attempt.number(), "processing podcast");
        // ...
        Ok(())
    }
}
```

`id()` is the ID the dispatch returned, `name()` is the job's name, `connection()` and `queue()` say where it came from, and `number()` counts the runs, starting at 1.

<a name="releasing-deleting-and-failing"></a>
### Releasing, deleting, and failing

The attempt also lets a job decide what happens to it next:

```rust
async fn handle(self, audio: Inject<AudioProcessor>, attempt: &Attempt) -> laravel::Result<()> {
    if audio.is_busy().await {
        attempt.release(30.seconds());
        return Ok(());
    }
    if self.podcast_id == 0 {
        attempt.delete();
        return Ok(());
    }

    audio.process(self.podcast_id).await
}
```

- `release(delay)` puts the job back on its queue, to run again once the delay passes. A release isn't a failure, so it doesn't count toward the job's `tries`.
- `delete()` removes the job without running it again or failing it.
- `fail(error)` fails the job for good, without retrying it, and runs its `failed` hook with the error.

Each request takes effect when `handle` returns, and a later request replaces an earlier one. A job that returns an error fails, even if it asked to be released. The `sync` connection never runs a job again, so a release there just ends the job.

<a name="handling-failures"></a>
### Handling failures

A job fails when `handle` returns an error, panics, or calls `attempt.fail`. To clean up once a job has failed for good, add an async `failed` method to its `impl`:

```rust
#[job]
impl ProcessPodcast {
    async fn handle(self, audio: Inject<AudioProcessor>) -> laravel::Result<()> {
        audio.process(self.podcast_id).await
    }

    async fn failed(self, error: &laravel::Error, mailer: Inject<Mailer>) -> laravel::Result<()> {
        mailer.podcast_failed(self.podcast_id, error).await
    }
}
```

`failed` receives a fresh copy of the job, decoded from its stored data, so any changes `handle` made to its own copy are gone. It takes the error as an `&laravel::Error`, plus the same kinds of arguments as `handle`, and returns `()` or `laravel::Result<()>`. If `failed` itself fails, the error goes to your [exception reporting](errors.md#reporting-errors).

A job that can't be decoded, such as one whose type was renamed after it was queued, fails without running `failed`, since there's no job to call it on.

<a name="testing"></a>
## Testing

<a name="faking-the-queue"></a>
### Faking the queue

Call `queue::fake()` to record dispatched jobs without pushing or running them, then make assertions on the handle it returns:

```rust
use laravel::Application;
use laravel::queue;
use laravel::testing::MakesHttpRequests;

#[laravel::test]
async fn uploading_a_podcast_queues_it_for_processing(app: Application) {
    let queue = queue::fake();

    app.post("/podcasts").json(&serde_json::json!({ "title": "Episode 1" })).await.assert_created();

    queue.assert_pushed::<ProcessPodcast>();
    queue.assert_pushed_where::<ProcessPodcast>(|job| job.podcast_id == 1 && job.queue() == "podcasts");
    queue.assert_pushed_times::<ProcessPodcast>(1);
}
```

The predicate receives a `Pushed<T>`, which dereferences to your job, so you can read its fields directly, and also has the job's `id()`, `connection()`, `queue()`, and `delay()`. To inspect jobs yourself, `queue.pushed::<ProcessPodcast>()` returns them in dispatch order. You may also use `assert_not_pushed::<T>()`, `assert_not_pushed_where`, and `assert_nothing_pushed()`.

The fake decodes each job from the data it would have stored, so a job that doesn't survive serialization fails the test. It records `dispatch_sync` too, on the `sync` connection, and records jobs dispatched inside a transaction when it commits.

To fake only some jobs, select them with `only`, or fake every job except some with `except`. The others are pushed normally:

```rust
let queue = queue::fake().only::<ProcessPodcast>();
let queue = queue::fake().except::<SendInvoice>();
```

The fake stays active while its handle is alive, and it covers the application's requests, commands, and scopes, as [event fakes](events.md#fake-lifetime-and-isolation) do. `#[laravel::test]` provides the application context for you.

<a name="testing-a-job"></a>
### Testing a job

To test a job's `handle` itself, run one attempt with `app.job(..)`, from the `RunsJobs` trait, and assert how it ended:

```rust
use laravel::testing::RunsJobs;
use laravel::time::ToSpan;

#[laravel::test]
async fn busy_processors_release_podcasts(app: Application) {
    app.job(ProcessPodcast { podcast_id: 42 })
        .await
        .assert_released_after(30.seconds());

    app.job(ProcessPodcast { podcast_id: 0 }).attempt(3).await.assert_deleted();
}
```

The job is serialized and decoded, then runs in a fresh context of the application, as a worker would run it, on the default connection. `attempt(n)` sets the number `attempt.number()` reports. The result has `assert_succeeded`, `assert_released`, `assert_released_after`, `assert_deleted`, `assert_failed`, and `assert_failed_with::<E>()`, which checks the error's type, and `error()` returns the error itself. A test attempt doesn't run the job's `failed` hook or retry it.

In tests, you'll usually set the default connection to `sync`, so jobs that aren't faked run as they're dispatched. The skeleton's `src/testing.rs` does this for you.

<a name="current-scope"></a>
## Current scope

Laravel Omega doesn't have a queue worker yet, so jobs on the `database` connection wait in their table until one arrives. Until then, use the `sync` connection to run jobs as they're dispatched. Failed job storage, unique jobs, job middleware, chains, batches, and the Redis and SQS drivers aren't available yet either.

For in-process work that doesn't need to survive a restart, [`task::background`](tasks.md#managed-background-work) and [background events](events.md#background-dispatch) run without a queue.
