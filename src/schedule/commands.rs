use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use comfy_table::Cell;
use futures_util::stream::{FuturesUnordered, StreamExt};
use jiff::tz::TimeZone;
use jiff::{Timestamp, Zoned};
use serde::Serialize;
use tokio::sync::OnceCell;
use tokio::time::Instant;
use tracing::Instrument;

use super::events::{ScheduledTaskFailed, ScheduledTaskFinished, ScheduledTaskSkipped, ScheduledTaskStarting};
use super::expression::SearchError;
use super::{Schedule, Task, TaskResult, relative};
use crate::cache::Lock;
use crate::console::markup::clean;
use crate::console::theme::elapsed;
use crate::console::{Commands, Console, clap, trap_stop};
use crate::container::Inject;
use crate::context::Context;
use crate::event;
use crate::exceptions::panic;
use crate::{Application, Result};

pub fn register(commands: &mut Commands) {
    commands.add::<Run>().add::<List>().add::<Work>().add::<ClearCache>();
}

/// Run due scheduled tasks.
#[derive(clap::Parser)]
#[command(name = "schedule:run")]
struct Run {
    /// Say nothing when no task is due, as `schedule:work` runs it every minute.
    #[arg(long, hide = true)]
    silent_when_idle: bool,
}

#[crate::console::command]
impl Run {
    async fn handle(self, app: &Application, schedule: Inject<Schedule>, console: &mut Console) -> Result<u8> {
        let mut stop = trap_stop(console)?;
        let now = crate::now().timestamp();
        let deadline = Instant::now() + remaining_minute(now);

        let due: Vec<_> = schedule
            .tasks
            .iter()
            .enumerate()
            .filter_map(|(index, task)| task.is_due(now, app.config()).then_some(index))
            .collect();
        if due.is_empty() && !self.silent_when_idle {
            console.info("No scheduled tasks are due.");
        }

        let invocation = Invocation {
            app: app.clone(),
            schedule: schedule.clone(),
            elections: schedule.tasks.iter().map(|_| OnceCell::new()).collect(),
            minute: now,
            captured: console.is_captured(),
        };

        let mut running = FuturesUnordered::new();
        let mut active = vec![false; schedule.tasks.len()];
        let mut repeats = vec![None; schedule.tasks.len()];
        let has_repeats = due.iter().any(|index| schedule.tasks[*index].repeat_seconds.is_some());
        let mut initial = 0;
        let mut repeat_cursor = 0;
        let mut blocking = None;
        let mut failed = false;
        let mut output_error = None;

        loop {
            let now = Instant::now();
            let finished =
                *stop.borrow() || output_error.is_some() || (initial == due.len() && (!has_repeats || now >= deadline));
            if finished && running.is_empty() {
                break;
            }
            let candidate = if finished || blocking.is_some() {
                None
            } else if initial < due.len() {
                Some((initial, due[initial]))
            } else {
                let ready = (0..due.len())
                    .map(|offset| (repeat_cursor + offset) % due.len())
                    .map(|position| (position, due[position]))
                    .find(|(_, index)| repeats[*index].is_some_and(|next| next <= now));
                if ready.is_none() {
                    repeat_cursor = 0;
                }
                ready
            };
            let next = repeats
                .iter()
                .flatten()
                .copied()
                .min()
                .unwrap_or(deadline)
                .min(deadline);
            tokio::select! {
                biased;
                Ok(()) = stop.changed() => {}
                Some(completion) = running.next(), if !running.is_empty() => {
                    let (index, result): (usize, Result<(Option<Progress>, bool)>) = completion;
                    active[index] = false;
                    if blocking == Some(index) { blocking = None; }
                    let progress = match result {
                        Ok((progress, task_failed)) => {
                            failed |= task_failed;
                            progress
                        }
                        Err(error) => {
                            failed = true;
                            Context::expect("scheduled execution failure").report_rendered(&error);
                            Some(Progress::Failed {
                                name: schedule.tasks[index].description.clone(),
                                duration: None,
                                error: Some(error.to_string()),
                            })
                        }
                    };
                    if let Some(progress) = progress
                        && let Err(error) = write_progress(progress, console)
                    {
                        output_error.get_or_insert(error);
                    }
                }
                () = std::future::ready(()), if candidate.is_some() => {
                    let (position, index) = candidate.expect("eligible task");
                    let task = &schedule.tasks[index];
                    let checked = Instant::now();
                    if *stop.borrow() { continue; }
                    if initial < due.len() {
                        initial += 1;
                    } else if checked >= deadline {
                        continue;
                    } else {
                        repeat_cursor = (position + 1) % due.len();
                    }
                    repeats[index] = task.repeat_seconds.map(|seconds| checked + Duration::from_secs(u64::from(seconds)));
                    if active[index] { continue; }
                    active[index] = true;
                    if task.sequential { blocking = Some(index); }
                    let invocation = invocation.clone();
                    let handle = crate::task::spawn(async move { panic::catch(invocation.attempt(index)).await });
                    running.push(async move { (index, handle.await.map_err(crate::Error::from).and_then(|result| result)) });
                }
                () = tokio::time::sleep_until(next), if !finished && blocking.is_none() && initial == due.len() => {}
            }
        }

        if let Some(error) = output_error {
            return Err(error);
        }
        Ok(u8::from(failed))
    }
}

enum Progress {
    Finished {
        name: String,
        duration: Duration,
    },
    Failed {
        name: String,
        duration: Option<Duration>,
        error: Option<String>,
    },
}

fn write_progress(message: Progress, console: &mut Console) -> Result<()> {
    match message {
        Progress::Finished { name, duration } => {
            let duration = console.muted(&elapsed(duration));
            console.success(format!("{name}  {duration}"));
        }
        Progress::Failed { name, duration, error } => {
            let mut line = format!("{name} failed");
            if let Some(duration) = duration {
                line.push_str("  ");
                line.push_str(&console.muted(&elapsed(duration)));
            }
            if let Some(error) = error {
                line.push('\n');
                line.push_str(&clean(&error));
            }
            console.error(line);
        }
    }

    Ok(console.ensure_written()?)
}

#[derive(Clone)]
struct Invocation {
    app: Application,
    schedule: Inject<Schedule>,
    elections: Arc<[OnceCell<bool>]>,
    minute: Timestamp,
    captured: bool,
}

enum Admission {
    Skipped,
    Admitted(Option<Lock>),
}

impl Invocation {
    /// Run one task, returning its progress line and whether the task or a listener failed.
    async fn attempt(self, index: usize) -> Result<(Option<Progress>, bool)> {
        let task = &self.schedule.tasks[index];
        let span = tracing::info_span!(target: crate::foundation::logging::SCHEDULE_TARGET, "scheduled_task", task = %task.description, otel.name = %task.description);
        self.app
            .scope(async || {
                crate::context::add("scheduled_task", &task.description);
                let overlap = match panic::catch(self.admit(index)).await {
                    Ok(Admission::Admitted(overlap)) => overlap,
                    Ok(Admission::Skipped) => {
                        return Ok((None, emit(ScheduledTaskSkipped { task: task.info() }).await));
                    }
                    Err(error) => {
                        let result = TaskResult {
                            task: task.info(),
                            exit_code: None,
                            error: Some(error.clone()),
                            duration: crate::time::ExactDuration::default(),
                            output: None,
                        };
                        Context::expect("scheduled filter failure").report_rendered(&error);
                        return Ok((Some(fail(result).await), true));
                    }
                };
                let outcome = panic::catch(async {
                    let failed = emit(ScheduledTaskStarting { task: task.info() }).await;
                    Ok((failed, task.execute(&self.app, self.captured).await))
                })
                .await;
                let released = release(overlap).await;
                let (mut failed, mut result) = outcome?;
                if let Err(error) = released {
                    result.error.get_or_insert(error);
                }
                failed |= emit(ScheduledTaskFinished { result: result.clone() }).await;
                if result.succeeded() {
                    let progress = Progress::Finished {
                        name: result.task.name.clone(),
                        duration: result.duration.into(),
                    };
                    Ok((Some(progress), failed))
                } else {
                    Ok((Some(fail(result).await), true))
                }
            })
            .instrument(span)
            .await
    }

    async fn admit(&self, index: usize) -> Result<Admission> {
        let task = &self.schedule.tasks[index];
        let store = self.schedule.cache_store.as_deref();
        if !task.filters_pass(self.minute).await? {
            return Ok(Admission::Skipped);
        }
        let overlap = task.overlap_lock(store)?;

        if let Some(lock) = &overlap
            && lock.is_locked().await?
        {
            return Ok(Admission::Skipped);
        }

        if task.on_one_runner
            && !*self.elections[index]
                .get_or_try_init(|| task.runner_should_run(self.minute, store))
                .await?
        {
            return Ok(Admission::Skipped);
        }

        if let Some(lock) = &overlap
            && !lock.acquire().await?
        {
            return Ok(Admission::Skipped);
        }
        Ok(Admission::Admitted(overlap))
    }
}

async fn fail(result: TaskResult) -> Progress {
    let progress = Progress::Failed {
        name: result.task.name.clone(),
        duration: Some(result.duration.into()),
        error: result.error.as_ref().map(ToString::to_string),
    };
    emit(ScheduledTaskFailed { result }).await;
    progress
}

async fn release(overlap: Option<Lock>) -> Result<()> {
    let Some(lock) = overlap else {
        return Ok(());
    };
    panic::catch(lock.release()).await.map(drop).inspect_err(|error| {
        Context::expect("scheduled overlap lock release").report(error.clone());
    })
}

/// List scheduled tasks.
#[derive(clap::Parser)]
#[command(name = "schedule:list")]
struct List {
    /// The timezone that times should be displayed in.
    #[arg(long)]
    timezone: Option<String>,
    /// Display the tasks scheduled to run on this environment.
    #[arg(long = "environment")]
    environments: Vec<String>,
    /// Sort the listed tasks by their next due date.
    #[arg(long)]
    next: bool,
    /// Print the tasks as JSON.
    #[arg(long)]
    json: bool,
}

#[crate::console::command]
impl List {
    async fn handle(self, schedule: Inject<Schedule>, console: &mut Console) -> Result<()> {
        let now = crate::now().timestamp();
        let display = match &self.timezone {
            Some(name) => {
                TimeZone::get(name).map_err(|_| crate::abort_with(500, format!("unknown timezone `{name}`")))?
            }
            None => TimeZone::UTC,
        };

        let mut tasks = Vec::new();
        for task in &schedule.tasks {
            if !self.environments.is_empty() && !task.runs_in_any(&self.environments) {
                continue;
            }
            let has_mutex = match task.overlap_lock(schedule.cache_store.as_deref())? {
                Some(lock) => lock.is_locked().await?,
                None => false,
            };
            let next = task.next_due(now, &display).map_err(|error| unlisted(task, error))?;
            tasks.push((task, has_mutex, next));
        }
        if self.next {
            tasks.sort_by_key(|(_, _, next)| next.timestamp());
        }

        if self.json {
            let mut rows = Vec::new();
            for (task, has_mutex, next) in tasks {
                // Without a display timezone, each task reads in its own...
                let timezone = if self.timezone.is_some() {
                    display.clone()
                } else {
                    task.timezone.clone()
                };
                let next = if self.timezone.is_some() {
                    next
                } else {
                    next.timestamp().to_zoned(timezone.clone())
                };
                for expression in task.expressions_in(now, &timezone) {
                    rows.push(JsonListing::new(task, expression, &timezone, now, &next, has_mutex));
                }
            }
            console.line(php_json(&rows)?);
        } else if tasks.is_empty() {
            console.info("No scheduled tasks found.");
        } else {
            let verbose = console.is_verbose();
            let repeats = tasks.iter().any(|(task, _, _)| task.repeat_seconds.is_some());
            let next_header = format!("Next run ({})", timezone_name(&display));
            let mut headers = vec!["Task"];
            if verbose {
                headers.push("Command");
            }
            headers.push("Schedule");
            if repeats {
                headers.push("Repeat");
            }
            headers.push(&next_header);

            let mut rows = Vec::new();
            for (task, has_mutex, next) in tasks {
                for expression in task.expressions_in(now, &display) {
                    let label = if has_mutex {
                        format!("{} [locked]", task.description)
                    } else {
                        task.description.clone()
                    };
                    let mut row = vec![Cell::new(label)];
                    if verbose {
                        row.push(Cell::new(task.command_line().unwrap_or_default()));
                    }
                    row.push(Cell::new(expression));
                    if repeats {
                        row.push(Cell::new(
                            task.repeat_seconds
                                .map_or(String::new(), |seconds| format!("{seconds}s")),
                        ));
                    }
                    let local = next.timestamp().to_zoned(display.clone());
                    row.push(Cell::new(local.strftime("%Y-%m-%d %H:%M:%S").to_string()));
                    rows.push(row);
                }
            }
            console.listing(headers, rows);
        }
        Ok(())
    }
}

fn unlisted(task: &Task, error: SearchError) -> crate::Error {
    crate::abort_with(
        500,
        format!("scheduled task `{}` has no next run: {error}", task.description),
    )
}

fn timezone_name(timezone: &TimeZone) -> &str {
    timezone.iana_name().unwrap_or("UTC")
}

#[derive(Serialize)]
struct JsonListing<'a> {
    expression: String,
    command: String,
    description: Option<&'a str>,
    next_due_date: String,
    next_due_date_human: String,
    timezone: String,
    has_mutex: bool,
    repeat_seconds: Option<u8>,
    environments: &'a [String],
    on_one_server: bool,
}

impl<'a> JsonListing<'a> {
    fn new(
        task: &'a Task,
        expression: String,
        timezone: &TimeZone,
        now: Timestamp,
        next: &Zoned,
        has_mutex: bool,
    ) -> Self {
        Self {
            expression,
            command: task.command_line().unwrap_or_else(|| task.description.clone()),
            description: task.name.as_deref(),
            next_due_date: next.strftime("%Y-%m-%d %H:%M:%S %:z").to_string(),
            next_due_date_human: relative::from_now(now, next.timestamp(), next.time_zone()),
            timezone: timezone_name(timezone).to_owned(),
            has_mutex,
            repeat_seconds: task.repeat_seconds,
            environments: &task.environments,
            on_one_server: task.on_one_runner,
        }
    }
}

/// Encode JSON with escaped slashes and non-ASCII characters, so the bytes match other
/// schedulers' listings.
fn php_json(value: &impl Serialize) -> Result<String> {
    struct Escaped;

    impl serde_json::ser::Formatter for Escaped {
        fn write_string_fragment<W: ?Sized + std::io::Write>(
            &mut self,
            writer: &mut W,
            fragment: &str,
        ) -> std::io::Result<()> {
            for character in fragment.chars() {
                match character {
                    '/' => writer.write_all(b"\\/")?,
                    ' '..='~' => writer.write_all(&[character as u8])?,
                    _ => {
                        let mut units = [0; 2];
                        for unit in character.encode_utf16(&mut units) {
                            write!(writer, "\\u{unit:04x}")?;
                        }
                    }
                }
            }
            Ok(())
        }
    }

    let mut bytes = Vec::new();
    value.serialize(&mut serde_json::Serializer::with_formatter(&mut bytes, Escaped))?;
    Ok(String::from_utf8(bytes).expect("escaped JSON is ASCII"))
}

/// Clear scheduled task overlap locks.
#[derive(clap::Parser)]
#[command(name = "schedule:clear-cache")]
struct ClearCache;

#[crate::console::command]
impl ClearCache {
    async fn handle(self, schedule: Inject<Schedule>, console: &mut Console) -> Result<()> {
        let mut cleared = false;
        for task in &schedule.tasks {
            if let Some(lock) = task.overlap_lock(schedule.cache_store.as_deref())?
                && lock.is_locked().await?
            {
                lock.force_release().await?;
                console.success(format!("Overlap lock cleared for `{}`.", task.description));
                cleared = true;
            }
        }
        if !cleared {
            console.info("No overlap locks found.");
        }
        Ok(())
    }
}

/// Run the scheduler every minute.
#[derive(clap::Parser)]
#[command(name = "schedule:work")]
struct Work;

#[crate::console::command]
impl Work {
    async fn handle(self, app: &Application, console: &mut Console) -> Result<u8> {
        if console.is_captured() {
            console.error("the `schedule:work` command requires the application's binary; use `schedule:run` to test scheduled tasks in-process");
            return Ok(1);
        }
        let mut stop = trap_stop(console)?;
        console.info("Running scheduled tasks every minute. Press Ctrl+C to stop.");
        let mut runs = FuturesUnordered::new();
        let timer = tokio::time::sleep(until_next_minute());
        tokio::pin!(timer);
        let mut last_minute = None;
        loop {
            if *stop.borrow() {
                break;
            }
            tokio::select! {
                biased;
                Ok(()) = stop.changed() => break,
                result = runs.next(), if !runs.is_empty() => {
                    if let Some(Err(error)) = result {
                        console.error(format!("failed to wait for the scheduler process: {error}"));
                    }
                }
                () = &mut timer => {
                    let minute = crate::now().timestamp().as_second().div_euclid(60);
                    if last_minute != Some(minute) {
                        let mut child = spawn_run(app, console.is_quiet())?;
                        runs.push(async move { child.wait().await });
                        last_minute = Some(minute);
                    }
                    timer.as_mut().reset(tokio::time::Instant::now() + until_next_minute());
                }
            }
        }
        while let Some(result) = runs.next().await {
            result?;
        }
        Ok(0)
    }
}

fn spawn_run(app: &Application, quiet: bool) -> std::io::Result<tokio::process::Child> {
    let mut command = tokio::process::Command::new(std::env::current_exe()?);
    command
        .arg("schedule:run")
        .arg("--no-interaction")
        .arg("--silent-when-idle")
        .current_dir(&app.config().app.base_path)
        .stdin(Stdio::null())
        .kill_on_drop(true);
    if quiet {
        command.arg("--quiet");
    }

    command.spawn()
}

fn until_next_minute() -> Duration {
    remaining_minute(crate::now().timestamp())
}

fn remaining_minute(now: Timestamp) -> Duration {
    let nanos = now.as_nanosecond().rem_euclid(60_000_000_000);
    Duration::from_nanos((60_000_000_000 - nanos) as u64)
}

async fn emit<E: Send + Sync + 'static>(event: E) -> bool {
    let Err(error) = panic::catch(event::dispatch(event)).await else {
        return false;
    };
    Context::expect("scheduler event failure").report(error);
    true
}
