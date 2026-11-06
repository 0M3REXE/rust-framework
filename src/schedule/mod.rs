//! Concurrent task scheduling, with calendar frequencies and sub-minute repeats.
//!
//! Define tasks in a [`#[schedule::tasks]`](macro@tasks) function,
//! [`ApplicationBuilder::with_schedule`](crate::foundation::ApplicationBuilder::with_schedule)
//! or [`Registrar::schedule`](crate::container::Registrar::schedule). Run the
//! application's `schedule:run` command every minute in production, or use
//! `schedule:work` locally. Tasks run concurrently unless marked [`Task::sequential`].
//! The scheduler awaits every admitted task, and doesn't replay missed minutes.
//! Due sub-minute tasks keep the runner alive for the remainder of that minute.
//!
//! ```
//! use laravel::Application;
//! Application::configure().with_schedule(|schedule, _| {
//!     schedule.call(|| async {}).name("prune").daily_at("02:00");
//!     schedule.command("inspire").hourly();
//! });
//! ```
//!
//! `schedule:run` starts every task due in the current UTC minute, whatever second it starts in.
//! Running it twice in one minute runs its tasks twice, unless they use [`Task::on_one_runner`].
//! When a task fails, by returning an error, exiting with a nonzero status, or panicking, the
//! scheduler reports the failure and still runs the other tasks. If any task, constraint, hook, or
//! event listener fails, `schedule:run` exits with status `1`. On `SIGINT` or `SIGTERM`, it stops
//! starting tasks and repeats, and waits for the running ones.
//!
//! A sub-minute task's repeats count from when `schedule:run` started, so starting at `12:00:23`
//! runs an `every_ten_seconds` task right away, then around `:33`, `:43`, and `:53`. Each repeat
//! checks the task's constraints again. A repeat that comes due while the previous run is still
//! going is skipped, not queued, and no repeat starts after the minute ends.
//!
//! `schedule:list --json` lists each task's `expression`, `command`, `description`,
//! `next_due_date`, `next_due_date_human`, `timezone`, `has_mutex`, `repeat_seconds`,
//! `environments`, and `on_one_server`. `command` shows an application command with an `app`
//! prefix, and a callback by its path. `has_mutex` says whether the task's overlap lock is held.
//! A task with no occurrence in the next four years makes `--json` fail.

mod callback;
pub(crate) mod commands;
pub mod events;
mod expression;
mod frequencies;
mod task;

pub use callback::FilterResult;
pub use task::Task;

use std::collections::HashSet;
use std::ffi::OsString;
use std::fmt;
use std::path::PathBuf;

use futures_util::future::BoxFuture;
use serde::Serialize;

use crate::Result;
use crate::config::Config;
use crate::container::{self, Callback, CallbackResult};
use crate::context::App;
use crate::event::Event;
use crate::time::ExactDuration;

type Call = container::BoxedCall;
type Filter = Box<dyn Fn() -> BoxFuture<'static, Result<bool>> + Send + Sync>;
type Hook = Box<dyn Fn(Event<TaskResult>) -> BoxFuture<'static, Result<()>> + Send + Sync>;

enum Action {
    Call(Call),
    Command(String),
    Exec(OsString),
    Shell(String),
}

/// Tasks registered by providers and the application, in admission order.
///
/// Registration appends tasks, including repeated commands with different options.
/// Each task defaults to every minute and concurrent execution. All schedules use UTC.
#[derive(Default)]
pub struct Schedule {
    pub(super) tasks: Vec<Task>,
    pub(super) cache_store: Option<String>,
    discovered_crates: HashSet<String>,
}

/// Mark the function that defines a crate's scheduled tasks. It takes the [`Schedule`], and
/// optionally the final [`Config`]:
///
/// ```
/// use laravel::schedule::{self, Schedule};
///
/// #[schedule::tasks]
/// fn schedule(schedule: &mut Schedule) {
///     schedule.command("inspire").hourly();
/// }
/// ```
///
/// Laravel Rust discovers these functions in the application's `app` library crate, so the
/// application registers nothing. They run after every provider's tasks and before
/// [`with_schedule`](crate::foundation::ApplicationBuilder::with_schedule) callbacks. Packages opt
/// in with [`Registrar::discover`](crate::container::Registrar::discover).
///
/// ```compile_fail
/// #[laravel::schedule::tasks]
/// async fn schedule(schedule: &mut laravel::schedule::Schedule) {}
/// ```
pub use laravel_rust_macros::schedule_tasks as tasks;

/// A function that [`macro@tasks`] registers for discovery.
#[doc(hidden)]
#[derive(Debug)]
pub struct __Registration {
    pub crate_name: &'static str,
    pub name: fn() -> &'static str,
    pub define: fn(&mut Schedule, &Config),
}
inventory::collect!(__Registration);

impl Schedule {
    /// Add the tasks of a crate's [`macro@tasks`] functions, once per crate.
    pub(crate) fn discover(&mut self, crate_name: &str, config: &Config) {
        if !self.discovered_crates.insert(crate_name.to_owned()) {
            return;
        }

        let mut functions: Vec<_> = inventory::iter::<__Registration>
            .into_iter()
            .filter(|function| function.crate_name == crate_name)
            .collect();
        functions.sort_unstable_by_key(|function| (function.name)());
        for function in functions {
            (function.define)(self, config);
        }
    }

    /// Choose the cache store used for scheduler locks and elections. The default is the application's default store.
    /// All scheduler hosts must use the same shared store and cache prefix.
    ///
    /// ```
    /// laravel::Application::configure().with_schedule(|schedule, _| {
    ///     schedule.use_cache("database");
    ///     schedule.call(|| async {}).name("heartbeat").on_one_runner();
    /// });
    /// ```
    pub fn use_cache(&mut self, store: impl Into<String>) -> &mut Self {
        self.cache_store = Some(store.into());
        self
    }

    /// Schedule a reusable async callback, optionally taking `Inject<T>` services and `Section<T>` config sections.
    /// The callback returns `()` or `laravel::Result<()>`.
    ///
    /// ```
    /// laravel::Application::configure().with_schedule(|schedule, _| {
    ///     schedule.call(|| async { tracing::info!("heartbeat"); }).every_five_minutes();
    /// });
    /// ```
    ///
    /// `schedule:list` shows a function by its path, and a closure by where
    /// it's scheduled, such as `Closure at: src/console/mod.rs:12`.
    #[track_caller]
    pub fn call<H, Args>(&mut self, callback: H) -> &mut Task
    where
        H: Callback<Args>,
        H::Output: CallbackResult,
    {
        let description = container::describe::<H>(std::panic::Location::caller());
        let task = self.push(description, Action::Call(container::boxed(callback)));
        task.dependencies = H::dependencies();
        task
    }

    /// Schedule a registered application command in a fresh application process.
    ///
    /// The command line splits into words as a POSIX shell would split them, without
    /// environment expansion or command substitution. The first word names the command and
    /// the rest are its arguments, ahead of any [`Task::args`]. A word that starts with `#`
    /// starts a comment, so quote it, as in `"slack:post '#deploys'"`. The task's description
    /// is the command line as written, without surrounding whitespace.
    ///
    /// ```
    /// laravel::Application::configure().with_schedule(|schedule, _| {
    ///     schedule.command("emails:send Taylor --force").daily();
    /// });
    /// ```
    ///
    /// An empty command line, or one with an unmatched quote or escape, makes the schedule invalid.
    pub fn command(&mut self, command: impl Into<String>) -> &mut Task {
        let command = command.into().trim().to_owned();
        let words = shlex::split(&command);
        let invalid = match &words {
            None => Some("the command line has an unmatched quote or escape"),
            Some(words) if words.is_empty() => Some("the command line is empty"),
            Some(_) => None,
        };
        let mut arguments = words.unwrap_or_default().into_iter();
        let name = arguments.next().unwrap_or_default();

        let task = self.push(command, Action::Command(name));
        task.args(arguments);
        task.invalid = invalid.map(str::to_owned);
        task
    }

    /// Schedule an external program without shell expansion or interpolation.
    ///
    /// ```
    /// laravel::Application::configure().with_schedule(|schedule, _| {
    ///     schedule.exec("node").args(["scripts/report.js"]).hourly();
    /// });
    /// ```
    pub fn exec(&mut self, program: impl Into<OsString>) -> &mut Task {
        let program = program.into();
        self.push(program.to_string_lossy().into_owned(), Action::Exec(program))
    }

    /// Schedule a shell command using `sh -c` on Unix or `cmd /C` on Windows.
    /// Pass only trusted application code, never unescaped user input.
    ///
    /// ```
    /// laravel::Application::configure().with_schedule(|schedule, _| {
    ///     schedule.shell("node scripts/report.js > storage/report.txt").daily();
    /// });
    /// ```
    pub fn shell(&mut self, command: impl Into<String>) -> &mut Task {
        let command = command.into();
        self.push(command.clone(), Action::Shell(command))
    }

    fn push(&mut self, description: String, action: Action) -> &mut Task {
        self.tasks.push(Task::new(description, action));
        self.tasks.last_mut().expect("the task was just registered")
    }

    pub(crate) fn check(&self, app: &App) -> Result<(), String> {
        for task in &self.tasks {
            task.validate(&app.commands)
                .map_err(|error| format!("scheduled task `{}`: {error}", task.description))?;
            app.services.require(
                &task.dependencies,
                &format!("the scheduled task `{}`", task.description),
            )?;
        }
        Ok(())
    }
}

impl fmt::Debug for Schedule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(self.tasks.iter().map(|task| &task.description))
            .finish()
    }
}

/// A scheduled task's definition, included in lifecycle events.
#[derive(Clone, Debug, Serialize)]
#[non_exhaustive]
pub struct TaskInfo {
    /// The explicit name, or the callback's or command's description.
    pub name: String,
    /// The application command, external program or shell script, or `None` for callbacks.
    pub command: Option<String>,
    /// Process arguments for display. This field alone decodes non-UTF-8 arguments lossily.
    pub arguments: Vec<String>,
    /// The five-field cron expression.
    pub expression: String,
}

/// Completion information supplied to after, success and failure hooks.
///
/// Hook handlers take `Event<TaskResult>`, followed by optional `Inject<T>` services and `Section<T>` config sections.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct TaskResult {
    /// The task that ran.
    pub task: TaskInfo,
    /// The process status, or zero for a successful callback. Signals have no numeric status.
    pub exit_code: Option<i32>,
    /// The execution or completion-hook error, if one occurred.
    ///
    /// Check what failed with [`Error::is`](crate::Error::is).
    pub error: Option<crate::Error>,
    /// The time spent in before hooks and task execution, excluding completion hooks.
    pub duration: ExactDuration,
    /// The output file, resolved against the application base path.
    pub output: Option<PathBuf>,
}

impl TaskResult {
    /// Whether this result is successful. The result that hooks receive describes the execution.
    /// The result in a finished event also includes completion-hook failures.
    #[must_use]
    pub fn succeeded(&self) -> bool {
        self.error.is_none() && self.exit_code == Some(0)
    }
}
