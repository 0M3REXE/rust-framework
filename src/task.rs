//! Concurrent operations and tasks that keep the application's context and tracing span.
//!
//! A handler that calls two services can wait for both at once, and a request that records
//! analytics doesn't need to wait for the write. A task started with Tokio directly loses the
//! application context, so `resolve`, `config` and `once` panic inside it. The functions here
//! carry the context and tracing span into the task. The
//! [concurrency guide](https://github.com/laravel/rust-framework/blob/main/docs/tasks.md) walks
//! through them.
//!
//! Use [`join!`] or [`try_join!`] for concurrent work within the calling task, [`select!`] to wait
//! for whichever of several operations finishes first, [`spawn`] for an independently scheduled
//! task, [`spawn_blocking`] for synchronous work, [`background`] for best-effort work that the
//! application's shutdown waits for, and [`Ticks`] for work that repeats while the server runs.
//!
//! ```no_run
//! use laravel::task;
//! # async fn profile(id: i64) -> laravel::Result<String> { Ok(String::new()) }
//! # async fn orders(id: i64) -> laravel::Result<Vec<i64>> { Ok(Vec::new()) }
//!
//! # async fn example(user_id: i64) -> laravel::Result<()> {
//! let (profile, orders) = task::try_join!(profile(user_id), orders(user_id))?;
//! # Ok(()) }
//! ```

pub(crate) mod ticks;

use tokio::runtime::Handle;
use tokio::task::JoinHandle;
use tracing::Instrument;

use crate::Result;
use crate::context::Context;
use crate::exceptions::panic;
use crate::foundation::Background;

pub use self::ticks::{Tick, Ticks};
pub use tokio::{join, select, try_join};

/// Spawn an async task with the caller's context and tracing span.
///
/// Returns Tokio's [`JoinHandle`], which resolves to the task's output.
///
/// The task shares the context, including values and `once` memos, rather than copying it.
/// Errors and unwind panics come back through the handle, and nothing reports them. Dropping the
/// handle detaches the task but doesn't cancel it. The server's graceful shutdown doesn't wait
/// for the task. Use [`background`] for fire-and-forget work that shutdown waits for.
///
/// # Panics
///
/// Panics outside an application context, or without a Tokio runtime.
///
/// ```no_run
/// async fn example() -> laravel::Result<String> {
///     let handle = laravel::task::spawn(async { laravel::url::to("/users") });
///     Ok(handle.await?)
/// }
/// ```
#[track_caller]
pub fn spawn<F>(future: F) -> JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    let context = Context::expect("laravel::task::spawn()");

    tokio::spawn(context.scope(future).instrument(tracing::Span::current()))
}

/// Run a synchronous closure on Tokio's blocking pool, keeping context and tracing.
///
/// Returns Tokio's [`JoinHandle`], which resolves to the closure's return value.
///
/// The closure shares the caller's context. Unwind panics come back through the handle. Started
/// blocking work can't be aborted, even if the caller times out or drops its handle. Limit how
/// many run at once for CPU-heavy work, and use an async task for ordinary async I/O. Server
/// shutdown doesn't wait for this work.
///
/// # Panics
///
/// Panics outside an application context, or without a Tokio runtime.
///
/// ```no_run
/// async fn example() -> laravel::Result<String> {
///     let name = laravel::task::spawn_blocking(|| laravel::config().app.name.clone()).await?;
///     Ok(name)
/// }
/// ```
#[track_caller]
pub fn spawn_blocking<F, T>(function: F) -> JoinHandle<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    let context = Context::expect("laravel::task::spawn_blocking()");
    let span = tracing::Span::current();

    tokio::task::spawn_blocking(move || span.in_scope(|| context.sync_scope(function)))
}

/// Schedule best-effort async work, reporting errors and unwind panics.
///
/// The work starts straight away, with the caller's shared context and tracing span. `Ok` means
/// the work started, not that it finished. The exception handler reports its error or panic.
///
/// The server waits for started work during graceful shutdown, and
/// [`Application::run`](crate::Application::run) waits once its console command finishes. Both
/// cancel the work at the deadline. Nested command invocations, test command invocations, and
/// custom runtimes don't wait for it. The work isn't deferred until after the response, and it
/// isn't durable. It has no retries and nothing runs it after the process exits. Use a
/// [queued job](crate::queue) for work that must happen.
///
/// # Errors
///
/// Fails without a Tokio runtime, or when the application has begun to shut down.
///
/// # Panics
///
/// Panics outside an application context.
///
/// ```no_run
/// async fn example() -> laravel::Result<()> {
///     laravel::task::background(async {
///         let url = laravel::url::to("/users");
///         tracing::info!(%url, "background work");
///         Ok(())
///     })?;
///     Ok(())
/// }
/// ```
#[track_caller]
pub fn background(future: impl Future<Output = Result<()>> + Send + 'static) -> Result<()> {
    let context = Context::expect("laravel::task::background()");
    let (runtime, work) = admit(&context, Context::background, "background tasks")?;

    run_background(context, &runtime, work, future);

    Ok(())
}

/// Find the runtime and admit background work with `admission`: `Context::background` for work
/// that starts now, or `Context::committed_work` for work held until its transaction commits.
pub(crate) fn admit(
    context: &Context,
    admission: fn(&Context) -> Option<Background>,
    work: &str,
) -> Result<(Handle, Background)> {
    let runtime = Handle::try_current()
        .map_err(|error| crate::abort_with(500, format!("{work} can't run without a Tokio runtime: {error}")))?;
    let admitted = admission(context).ok_or_else(|| {
        crate::abort_with(
            503,
            format!("{work} can't start while the application is shutting down"),
        )
    })?;

    Ok((runtime, admitted))
}

pub(crate) fn run_background(
    context: Context,
    runtime: &Handle,
    work: Background,
    future: impl Future<Output = Result<()>> + Send + 'static,
) {
    // Nothing awaits background work, so it belongs to no factory and no transaction...
    let context = context.without_factory();
    #[cfg(feature = "database")]
    let context = context.without_database_transaction();
    let cut_off = context.cutting_off();
    runtime.spawn(
        context
            .clone()
            .scope(async move {
                let _work = work;
                let result = tokio::select! {
                    biased;
                    () = cut_off => return,
                    result = panic::catch(future) => result,
                };

                if let Err(error) = result {
                    context.report(error);
                }
            })
            .instrument(tracing::Span::current()),
    );
}
