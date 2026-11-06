# Task scheduling

- [Introduction](#introduction)
- [Defining schedules](#defining-schedules)
    - [Scheduling commands and programs](#scheduling-commands-and-programs)
    - [Scheduling from packages](#scheduling-from-packages)
- [Frequencies and constraints](#frequencies-and-constraints)
    - [Additional constraints](#additional-constraints)
    - [Timezones](#timezones)
- [Running the scheduler](#running-the-scheduler)
    - [Running the scheduler locally](#running-the-scheduler-locally)
    - [Listing tasks](#listing-tasks)
- [Preventing overlap](#preventing-overlap)
- [Running on one runner](#running-on-one-runner)
- [Running tasks in order](#concurrent-tasks)
- [Sub-minute tasks](#sub-minute-tasks)
- [Output and hooks](#output-and-hooks)
- [Events](#lifecycle-events)
- [Testing](#testing)

<a name="introduction"></a>
## Introduction

A cron entry for every recurring task gets hard to manage: the schedule lives on the server, out of source control, and you have to log in to see or change it. Laravel Rust's scheduler keeps your schedule in your application's code instead, next to the commands it runs, so it ships and gets reviewed with everything else. Your server needs only one cron entry, which runs the scheduler every minute.

<a name="defining-schedules"></a>
## Defining schedules

The skeleton defines its schedule in the `schedule` function of `src/console/mod.rs`. Laravel Rust finds the `#[schedule::tasks]` function in your application on its own, so there's nothing to register. This schedule calls an async function every day at midnight to delete old records:

```rust
use laravel::db;
use laravel::schedule::{self, Schedule};

#[schedule::tasks]
fn schedule(schedule: &mut Schedule) {
    schedule.call(prune_recent_users).name("prune-recent-users").daily();
}

async fn prune_recent_users() -> laravel::Result<()> {
    db::table("recent_users").delete().await?;

    Ok(())
}
```

A callback may be an async function or closure that returns `()` or `laravel::Result<()>`. It may take services as `Inject<T>` and [config sections](configuration.md#your-own-config-sections) as `Section<T>`, which the scheduler resolves when the task runs. Each task runs in a fresh [application context](context.md), so configuration, services, and error reporting work as they do in a handler. The `schedule` function may also take the final `&Config` when its tasks depend on configuration.

For work that takes more than a few seconds, [dispatch a queued job](queues.md#dispatching-jobs) from the callback, so a deploy or a crash doesn't lose it.

<a name="scheduling-commands-and-programs"></a>
### Scheduling commands and programs

`command` runs one of your [console commands](console.md#writing-commands) in a new process of your application. Write the command line as you would type it. The scheduler splits it into words the way a shell does, but runs no shell, so `$HOME` and `*` stay as written:

```rust
schedule.command("emails:send Taylor --force").daily_at("08:00");
```

When your code computes an argument, such as a value from configuration, pass it with `args` instead. The scheduler adds `args` after the command line's own arguments, exactly as given, so spaces, quotes, and `$` need no escaping. `exec` runs another program and takes its arguments the same way:

```rust
use laravel::config::Config;
use laravel::schedule::{self, Schedule};

#[schedule::tasks]
fn schedule(schedule: &mut Schedule, config: &Config) {
    schedule.command("backup:run --disk").args([&config.filesystems.default]).daily();
    schedule.exec("node").args(["scripts/report.js"]).hourly();
}
```

To run a shell command line, with pipes or redirects, use `shell`:

```rust
schedule.shell("node scripts/report.js | gzip > storage/report.gz").daily();
```

Pass `shell` only command lines you wrote, never user input. Processes run in your application's base directory, so relative paths start there.

<a name="scheduling-from-packages"></a>
### Scheduling from packages

A package schedules its tasks from its [service provider's](providers.md) `register` method:

```rust
use laravel::container::Registrar;
use laravel::foundation::ServiceProvider;

impl ServiceProvider for ReportsProvider {
    fn register(&self, app: &mut Registrar) {
        app.commands().add::<GenerateReport>();

        app.schedule().command("reports:generate").daily_at("06:00");
    }
}
```

Here, `ReportsProvider` is the package's provider, and `GenerateReport` is its [command struct](console.md#command-structs). Scheduling the same command twice adds a second task, rather than replacing the first.

<a name="frequencies-and-constraints"></a>
## Frequencies and constraints

A task runs every minute unless you choose another frequency:

| Method | Schedule |
| --- | --- |
| `cron("*/5 8-17 * * MON-FRI")` | A custom five-field cron expression |
| `every_second()`, `every_five_seconds()`, `every_thirty_seconds()`, and others | Repeat within each minute, as [sub-minute tasks](#sub-minute-tasks) describes |
| `every_minute()` | Every minute |
| `every_two_minutes()`, `every_five_minutes()`, `every_fifteen_minutes()`, and others | Every few minutes |
| `hourly()`, `hourly_at(17)` | Every hour, at minute zero or the given minute |
| `every_two_hours()`, `every_six_hours()`, and others | Every few hours from midnight |
| `daily()`, `daily_at("13:00")` | Every day, at midnight or the given time |
| `twice_daily(1, 13)`, `twice_daily_at(1, 13, 15)` | At two hours, at minute zero or the given minute |
| `weekly()`, `weekly_on(1, "08:00")` | Sunday at midnight, or the given weekday and time |
| `monthly()`, `monthly_on(4, "15:00")` | The first day at midnight, or the given day and time |
| `days_of_month([1, 10, 20])` | The given days of the month, at midnight |
| `twice_monthly(1, 16, "13:00")` | Two days of the month, at the given time |
| `last_day_of_month("15:00")` | The month's last day, at the given time |
| `quarterly()`, `quarterly_on(4, "14:00")` | January, April, July, and October |
| `yearly()`, `yearly_on(6, 1, "17:00")` | January 1st at midnight, or the given month, day, and time |

You may narrow a frequency to certain days or a time. `weekdays`, `weekends`, and `mondays` through `sundays` pick days of the week, `days([0, 3])` picks them by number, counting Sunday as 0, and `at("13:00")` sets the time:

```rust
schedule.command("reports:generate").weekly().mondays().at("13:00");
```

<a name="additional-constraints"></a>
### Additional constraints

`between` runs a task only within a window of time, and `unless_between` skips it within one. Both include the end times, and the window may span midnight, such as `23:00` to `04:00`:

```rust
schedule.command("emails:send").hourly().between("08:00", "17:00");
```

`environments` runs a task only in the given [environments](configuration.md):

```rust
schedule.command("emails:send").daily().environments(["staging", "production"]);
```

`when` runs a task only when an async predicate returns `true`, and `skip` skips it when one does. A predicate returns `bool` or `laravel::Result<bool>`, and may take services as `Inject<T>` and config sections as `Section<T>`:

```rust
schedule
    .command("emails:send")
    .daily()
    .skip(async || {
        let today = laravel::now();

        today.month() == 12 && today.day() == 25
    });
```

<a name="timezones"></a>
### Timezones

Every schedule runs in UTC, and there's no setting for another timezone. To run a task at a local time that shifts with daylight saving, schedule both possible UTC times, and add a [`when` constraint](#additional-constraints) that checks the local hour.

<a name="running-the-scheduler"></a>
## Running the scheduler

The `schedule:run` command starts every task that's due in the current minute. On your server, add a single cron entry that runs it every minute, using your deployed application's binary:

```cron
* * * * * cd /path/to/your-app && ./your-app schedule:run >> /dev/null 2>&1
```

Due tasks run at the same time, and `schedule:run` waits for all of them before it exits. When a task fails, the scheduler reports the failure to your [exception handler](errors.md#reporting-errors) and still runs the other tasks. The scheduler doesn't catch up on minutes it missed, such as while the server was down.

<a name="running-the-scheduler-locally"></a>
### Running the scheduler locally

On your local machine, run `schedule:work` instead of adding a cron entry. It runs `schedule:run` at the start of every minute and shows its output until you stop it:

```shell
cargo run -- schedule:work
```

<a name="listing-tasks"></a>
### Listing tasks

`schedule:list` shows every task with its schedule and next run time, in UTC. Add `-v` to include each process's full command line, or `--json` for other tools to read:

```shell
cargo run -- schedule:list
```

<a name="preventing-overlap"></a>
## Preventing overlap

By default, a task runs even if its previous run is still going. To skip a run while an earlier one is still in progress, use `without_overlapping`:

```rust
schedule.command("emails:send").every_minute().without_overlapping();
```

`without_overlapping` is especially useful for tasks whose run time varies a lot, so you can't predict how long one will take. It holds a lock in your [cache](cache.md), which expires after 24 hours. To choose a shorter time, use `without_overlapping_for`, and pick a length longer than the task's longest run:

```rust
use laravel::time::ToSpan;

schedule
    .call(prune_recent_users)
    .name("prune-recent-users")
    .every_minute()
    .without_overlapping_for(10.minutes());
```

A callback that uses `without_overlapping` needs a `name`, because the lock is named after it.

If a crash leaves a task's lock behind, the `schedule:clear-cache` command releases the overlap locks of every task. Run it only to recover from a crash, because it also releases the locks of tasks that are still running:

```shell
cargo run -- schedule:clear-cache
```

<a name="running-on-one-runner"></a>
## Running on one runner

When `schedule:run` runs on several servers, every server runs every task. Say you generate a report every Friday night, and three servers run the scheduler: you get three reports. `on_one_runner` makes sure that only one of them runs the task each minute:

```rust
schedule.command("reports:generate").fridays().at("17:00").on_one_runner();
```

The first server to reach the task takes a lock in your cache for that minute, and the others skip it. Every server must share the same cache, so use the `database` or `redis` [cache store](cache.md). If your default store isn't shared, choose another with `use_cache`, which applies to the whole schedule. The `database` store needs its [lock table](cache.md#the-database-lock-table):

```rust
#[schedule::tasks]
fn schedule(schedule: &mut Schedule) {
    schedule.use_cache("database");

    schedule.command("reports:generate").fridays().at("17:00").on_one_runner();
}
```

`on_one_runner` doesn't stop a long task from overlapping the next minute's run, so combine it with [`without_overlapping`](#preventing-overlap) when a run may last longer than a minute.

<a name="shared-cache-requirements"></a>
<a name="stable-definition-identities"></a>
#### Naming tasks

Servers recognize a task by its name, schedule, and the command it runs. A callback that uses `on_one_runner` needs a `name`, because a function's type name can change between builds. When you schedule the same callback several times with different values, give each one its own name:

```rust
for account in [42, 84] {
    schedule
        .call(move || async move { tracing::info!(account, "Checking account") })
        .name(format!("check-account-{account}"))
        .hourly()
        .on_one_runner();
}
```

<a name="concurrent-tasks"></a>
## Running tasks in order

Due tasks start in the order you defined them, but run at the same time, so they may finish in any order. When the tasks after one should wait for it to finish, mark it `sequential`:

```rust
schedule.command("reports:generate").hourly();
schedule.command("accounts:reconcile").hourly().sequential();
schedule.command("statements:send").hourly();
```

Here, `statements:send` waits for reconciliation to finish, but reconciliation doesn't wait for the report that started before it. If several steps must always run together, put them in one callback or command.

<a name="sub-minute-tasks"></a>
## Sub-minute tasks

A task may run as often as every second:

```rust
schedule.command("orders:sync").every_ten_seconds();
```

When a sub-minute task is due, `schedule:run` stays alive for the rest of the minute and repeats the task within it. The other frequency methods still pick the minutes, so `every_ten_seconds().weekdays()` repeats only on weekdays. A repeat that comes due while the previous run is still going is skipped. Keep sub-minute tasks short, and use [`on_one_runner`](#running-on-one-runner) when several servers run the scheduler.

When you deploy, the old `schedule:run` process may run a sub-minute task until its minute ends. To stop it sooner, send it `SIGTERM`.

For work that repeats inside each server process, such as flushing counts buffered in memory, use a [tick](tasks.md#ticks) instead. Ticks run inside `serve` and need no cron entry.

<a name="output-and-hooks"></a>
## Output and hooks

The scheduler discards a process's output by default. To keep it, `send_output_to` writes it to a file, and `append_output_to` adds it to the end of one. Create the file's directory first:

```rust
schedule.command("emails:send").daily().send_output_to("storage/logs/emails.log");
```

The scheduler doesn't capture a callback's output, so [log](logging.md) from callbacks instead.

You may run code before a task with `before`, and after it with `after`, `on_success`, and `on_failure`. A failing `before` hook stops the task. The other hooks receive an `Event<TaskResult>`, which holds the task's `error`, `exit_code`, `duration`, and `output` file:

```rust
use laravel::event::Event;
use laravel::schedule::TaskResult;

schedule
    .command("emails:send")
    .daily()
    .before(async || tracing::info!("Sending emails"))
    .on_success(async |result: Event<TaskResult>| {
        tracing::info!(duration = ?result.duration, "Sent emails");
    })
    .on_failure(async |result: Event<TaskResult>| {
        tracing::error!(error = ?result.error, "Couldn't send emails");
    });
```

Hooks may take services as `Inject<T>` and config sections as `Section<T>`, like callbacks.

<a name="lifecycle-events"></a>
## Events

The scheduler dispatches [events](events.md) from `laravel::schedule::events` as tasks run, so you may handle every task's failures in one place:

| Event | Dispatched when |
| --- | --- |
| `ScheduledTaskStarting` | A task starts. |
| `ScheduledTaskFinished` | A task and its hooks finish, whether or not it succeeded. |
| `ScheduledTaskSkipped` | A due task is skipped by a constraint, by another runner, or by an overlap lock. |
| `ScheduledTaskFailed` | A task, constraint, lock, or hook fails. |

While a task runs, its log lines carry its description as the `scheduled_task` [context](context.md) value.

<a name="testing"></a>
## Testing

To test your schedule, [travel](testing.md#time-travel) to the minute a task should run, then run the scheduler:

```rust
use laravel::testing::prelude::*;
use laravel::time::Timestamp;

#[laravel::test]
async fn it_prunes_recent_users_at_midnight(app: Application) {
    app.travel_to("2026-10-06T00:00:00Z".parse::<Timestamp>().unwrap());

    app.command("schedule:run").await.assert_successful();

    // Assert that the old records are gone...
}
```

Callbacks and programs run as usual. Scheduled commands run in the test's own process, rather than in a new one. Time travel picks the minute that `schedule:run` starts in, but sub-minute repeats still wait in real time.
