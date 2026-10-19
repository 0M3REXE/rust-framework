//! Queues: jobs that run later, outside the request that dispatched them.
//!
//! A job is a serializable struct whose `impl` is marked with [`#[job]`](macro@job). Dispatching
//! it pushes it to a connection, which keeps it until a worker runs it:
//!
//! ```no_run
//! use laravel::container::Inject;
//! use laravel::queue::job;
//! # pub struct AudioProcessor;
//! # impl AudioProcessor { async fn process(&self, id: i64) -> laravel::Result<()> { Ok(()) } }
//!
//! #[derive(serde::Serialize, serde::Deserialize)]
//! pub struct ProcessPodcast {
//!     pub podcast_id: i64,
//! }
//!
//! #[job(queue = "podcasts", tries = 3, backoff = [10.seconds(), 1.minutes()], timeout = 2.minutes())]
//! impl ProcessPodcast {
//!     async fn handle(self, audio: Inject<AudioProcessor>) -> laravel::Result<()> {
//!         audio.process(self.podcast_id).await
//!     }
//! }
//!
//! # async fn example() -> laravel::Result<()> {
//! ProcessPodcast { podcast_id: 42 }.dispatch().await?;
//! # Ok(()) }
//! ```
//!
//! The connections are named in `config.queue`, each using the `database`, `sync` or `null`
//! driver. Looking a connection up never opens its backend.

mod attempt;
#[cfg(feature = "database")]
pub(crate) mod commands;
#[cfg(feature = "database")]
mod database;
mod dispatch;
pub mod events;
mod fake;
mod job;
mod payload;
#[cfg(feature = "database")]
mod worker;

use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::time::Duration;

use futures_util::FutureExt;

use crate::config::queue::{ConnectionConfig, FailedJobs, Queue as QueueConfig};
use crate::container::{self, Inject, Resolver, Services};
use crate::context::Context;
use crate::{Error, Result};

pub use self::attempt::Attempt;
pub use self::dispatch::{Delay, PendingDispatch};
pub use self::fake::{Pushed, QueueFake, fake};
#[doc(hidden)]
pub use self::job::__Registration;
pub use self::job::{Job, JobId, JobOptions, JobResult, JobTimedOut};
pub(crate) use self::payload::{Outcome, Payload, Place};

/// Make a serializable struct a queued job, from the `impl` holding its async `handle` method.
///
/// `handle` consumes `self` and may take [`Inject<T>`](crate::container::Inject) services,
/// [`Section<T>`](crate::config::Section) config sections and an [`&Attempt`](Attempt), in any
/// order. It returns `()` or `laravel::Result<()>`. An optional async `failed` method runs once
/// the job has failed for good, with the error as an `&laravel::Error` argument and the same
/// kinds of arguments as `handle`.
///
/// The attribute adds `dispatch` and `dispatch_sync` methods, implements [`Job`] and registers
/// the job, so a worker can find it by name. Its options are all optional:
///
/// | Option | Meaning |
/// | --- | --- |
/// | `name = "podcasts.process"` | The name the job is stored under. Defaults to the type's path |
/// | `queue = "podcasts"` | The queue it joins unless its dispatch names another |
/// | `tries = 3` | How many failed attempts it gets |
/// | `backoff = 30.seconds()` or `backoff = [10.seconds(), 1.minutes()]` | How long to wait before each retry |
/// | `timeout = 2.minutes()` | How long one attempt may run |
/// | `retry_for = 1.hours()` | How long after dispatch it may keep being retried |
///
/// Durations are [`ToSpan`](crate::time::ToSpan) spans, or any other duration.
///
/// ```no_run
/// use laravel::container::Inject;
/// use laravel::queue::{Attempt, job};
/// # pub struct Mailer;
/// # impl Mailer { async fn send(&self, id: i64) -> laravel::Result<()> { Ok(()) } }
/// # impl Mailer { async fn alert(&self, error: &laravel::Error) {} }
///
/// #[derive(serde::Serialize, serde::Deserialize)]
/// pub struct SendInvoice {
///     pub invoice_id: i64,
/// }
///
/// #[job(name = "invoices.send", tries = 5, backoff = 1.minutes())]
/// impl SendInvoice {
///     async fn handle(self, mailer: Inject<Mailer>, attempt: &Attempt) -> laravel::Result<()> {
///         mailer.send(self.invoice_id).await
///     }
///
///     async fn failed(self, error: &laravel::Error, mailer: Inject<Mailer>) {
///         mailer.alert(error).await;
///     }
/// }
/// ```
///
/// ```compile_fail
/// #[derive(serde::Serialize, serde::Deserialize)]
/// struct Invalid;
/// #[laravel::queue::job(tries = 0)]
/// impl Invalid { async fn handle(self) {} }
/// ```
///
/// ```compile_fail
/// struct NotSerializable;
/// #[laravel::queue::job]
/// impl NotSerializable { async fn handle(self) {} }
/// ```
pub use laravel_omega_macros::job;

/// The application's queue connections, by name.
///
/// Resolve it with [`manager`] or inject it with `Inject<QueueManager>`.
pub struct QueueManager {
    default: String,
    connections: BTreeMap<String, ConnectionConfig>,
    #[cfg_attr(not(feature = "database"), allow(dead_code))]
    failed: FailedJobs,
    fakes: Arc<fake::Fakes>,
    /// Gives the database driver the application's database manager.
    #[cfg_attr(not(feature = "database"), allow(dead_code))]
    services: Resolver,
}

impl QueueManager {
    pub(crate) fn new(config: &QueueConfig, services: Resolver) -> Self {
        Self {
            default: config.default.clone(),
            connections: config.connections.clone(),
            failed: config.failed.clone(),
            fakes: Arc::default(),
            services,
        }
    }

    /// The application's queue manager, which every application registers.
    fn of(services: &Services) -> Inject<Self> {
        Inject::new(
            services
                .built()
                .expect("the application registers its queue manager as an instance"),
        )
    }

    /// The default connection's name, from `config.queue.default`.
    #[must_use]
    pub fn default_connection(&self) -> &str {
        &self.default
    }

    /// The names of every connection, sorted.
    #[must_use]
    pub fn connection_names(&self) -> Vec<String> {
        self.connections.keys().cloned().collect()
    }

    fn connection(&self, name: &str) -> Result<&ConnectionConfig> {
        self.connections
            .get(name)
            .ok_or_else(|| Error::msg(500, format!("The queue connection `{name}` is not defined")))
    }

    /// The queue a connection's jobs join when neither the job nor its dispatch names one.
    fn connection_queue(connection: &ConnectionConfig) -> String {
        match connection {
            ConnectionConfig::Database(database) => database.queue.clone(),
            ConnectionConfig::Sync | ConnectionConfig::Null => "default".to_owned(),
        }
    }

    /// The queue a job joins on a connection when its dispatch doesn't name one: the job's own,
    /// or else the connection's.
    fn default_queue<J: Job>(&self, connection: &str) -> Result<String> {
        let connection = self.connection(connection)?;

        Ok(J::options()
            .queue
            .map_or_else(|| Self::connection_queue(connection), str::to_owned))
    }

    async fn push(&self, connection: &str, queue: &str, payload: &Payload, delay: Duration) -> Result<()> {
        match self.connection(connection)? {
            ConnectionConfig::Null => Ok(()),
            ConnectionConfig::Sync => payload.run_once(connection, queue).await,
            ConnectionConfig::Database(config) => self.push_to_database(config, queue, payload, delay).await,
        }
    }

    #[cfg(feature = "database")]
    async fn push_to_database(
        &self,
        config: &crate::config::queue::DatabaseQueue,
        queue: &str,
        payload: &Payload,
        delay: Duration,
    ) -> Result<()> {
        let database = self.database()?;

        database::Jobs::new(&database, config)?
            .push(queue, payload.encode()?, delay)
            .await
    }

    #[cfg(not(feature = "database"))]
    #[allow(clippy::unused_async)]
    async fn push_to_database(
        &self,
        _config: &crate::config::queue::DatabaseQueue,
        _queue: &str,
        _payload: &Payload,
        _delay: Duration,
    ) -> Result<()> {
        Err(Error::msg(
            500,
            "The database queue needs a database driver feature: `database-sqlite`, `database-postgres` or `database-mysql`",
        ))
    }

    #[cfg(feature = "database")]
    fn database(&self) -> Result<Arc<crate::db::DatabaseManager>> {
        self.services
            .built::<crate::db::DatabaseManager>()
            .ok_or_else(|| Error::msg(500, "The database queue needs the database manager"))
    }

    /// A database connection's jobs table and its default queue, for a worker or command.
    #[cfg(feature = "database")]
    pub(crate) fn jobs(&self, connection: &str) -> Result<(database::Jobs, String)> {
        match self.connection(connection)? {
            ConnectionConfig::Database(config) => {
                let database = self.database()?;
                Ok((database::Jobs::new(&database, config)?, config.queue.clone()))
            }
            other => Err(Error::msg(
                500,
                format!(
                    "The queue connection `{connection}` uses the `{}` driver, which keeps no jobs to work",
                    other.driver()
                ),
            )),
        }
    }

    /// The failed jobs table, or `None` when failed jobs aren't kept.
    #[cfg(feature = "database")]
    pub(crate) fn failed(&self) -> Result<Option<database::Failed>> {
        match &self.failed {
            FailedJobs::Database(config) => {
                let database = self.database()?;
                Ok(Some(database::Failed::new(&database, config)?))
            }
            FailedJobs::Null => Ok(None),
        }
    }
}

impl fmt::Debug for QueueManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QueueManager")
            .field("default", &self.default)
            .field("connections", &self.connection_names())
            .finish_non_exhaustive()
    }
}

/// Check the queue configuration and the registered jobs before the application starts.
pub(crate) fn validate(config: &QueueConfig) -> Result<(), String> {
    if !config.connections.contains_key(&config.default) {
        return Err(format!(
            "the default queue connection `{}` isn't defined",
            config.default
        ));
    }

    #[cfg(feature = "database")]
    for (name, connection) in &config.connections {
        if let ConnectionConfig::Database(database) = connection
            && !database::is_valid_table(&database.table)
        {
            return Err(format!(
                "the queue connection `{name}` uses the table `{}`, which must be letters, digits and underscores, \
                 optionally schema-qualified",
                database.table
            ));
        }
    }
    #[cfg(feature = "database")]
    if let FailedJobs::Database(failed) = &config.failed
        && !database::is_valid_table(&failed.table)
    {
        return Err(format!(
            "failed jobs use the table `{}`, which must be letters, digits and underscores, optionally schema-qualified",
            failed.table
        ));
    }

    job::check_names()
}

/// Resolve the application's queue manager from its context.
///
/// # Panics
///
/// Panics outside an application context.
#[must_use]
#[track_caller]
pub fn manager() -> Inject<QueueManager> {
    container::built("laravel::queue::manager()")
}

/// Dispatch a job: await the returned [`PendingDispatch`] to push it, after optionally choosing
/// its connection, queue and delay. Jobs marked with [`#[job]`](macro@job) have a `dispatch`
/// method that calls this.
///
/// Awaiting returns the job's [`JobId`]. Inside a database transaction, the job waits for the
/// transaction to commit, and is discarded if it rolls back.
///
/// # Errors
///
/// Awaiting fails when the connection isn't defined, the job can't be encoded, or the connection
/// can't take it. A job on the `sync` connection runs as it's pushed, so its error is returned too.
///
/// # Panics
///
/// Awaiting panics outside a request, command or [`Application::scope`](crate::Application::scope).
#[track_caller]
pub fn dispatch<J: Job>(job: J) -> PendingDispatch<J> {
    PendingDispatch::new(job)
}

/// Run a job straight away in this process, rather than queueing it, as the `sync` connection
/// does. Jobs marked with [`#[job]`](macro@job) have a `dispatch_sync` method that calls this.
///
/// The job runs in a fresh context of the application, with the dispatching context's values,
/// and doesn't wait for a database transaction to commit. A failure runs its `failed` hook.
///
/// # Errors
///
/// Returns the job's error, or a failure to encode or decode it.
///
/// # Panics
///
/// Panics outside a request, command or [`Application::scope`](crate::Application::scope).
#[track_caller]
pub fn dispatch_sync<J: Job>(job: J) -> impl Future<Output = Result<()>> + Send {
    dispatch::run_now(job, std::panic::Location::caller())
}

/// Run a job's future, turning a panic into an error.
async fn catch<F: Future<Output = Result<()>>>(future: F) -> Result<()> {
    AssertUnwindSafe(future)
        .catch_unwind()
        .await
        .unwrap_or_else(|panic| Err(crate::exceptions::panic::into_error(&*panic)))
}

/// A service or config section a job's methods receive.
#[doc(hidden)]
pub trait __Dependency: sealed::Dependency + Sized + Send + 'static {
    fn resolve(job: &'static str) -> impl Future<Output = Result<Self>> + Send;
}

impl<T: ?Sized + Send + Sync + 'static> __Dependency for Inject<T> {
    fn resolve(job: &'static str) -> impl Future<Output = Result<Self>> + Send {
        let context = Context::expect("queued job injection");

        async move {
            container::inject_in(&context)
                .await
                .map_err(|error| error.for_boot(format!("Injecting job `{job}` failed")))
        }
    }
}

impl<T: Send + Sync + 'static> __Dependency for crate::config::Section<T> {
    fn resolve(_job: &'static str) -> impl Future<Output = Result<Self>> + Send {
        let context = Context::expect("queued job injection");

        async move { Self::of(context.config()) }
    }
}

mod sealed {
    pub trait Dependency {}
    impl<T: ?Sized + Send + Sync + 'static> Dependency for crate::container::Inject<T> {}
    impl<T: Send + Sync + 'static> Dependency for crate::config::Section<T> {}
}

#[doc(hidden)]
pub use inventory as __inventory;
