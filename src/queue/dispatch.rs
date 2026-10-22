//! Dispatching a job: choosing its connection, queue and delay, then pushing it.

use std::future::IntoFuture;
use std::panic::Location;
use std::time::Duration;

use futures_util::future::BoxFuture;
use jiff::{SignedDuration, Span, Timestamp, Zoned};

use super::chain::EncodedJob;
use super::debounce;
use super::payload::Payload;
use super::{Job, JobId, QueueManager};
use crate::Result;
use crate::container::Inject;
use crate::context::Context;

/// A job on its way to the queue. Await it to push the job, after choosing where it goes.
///
/// Inside a database transaction, the job is held until the transaction commits, and discarded if
/// it rolls back, so a worker never runs it against data that isn't committed. Awaiting then
/// returns as soon as the job is held.
///
/// ```no_run
/// # #[derive(serde::Serialize, serde::Deserialize)]
/// # pub struct ProcessPodcast { pub podcast_id: i64 }
/// # #[laravel::queue::job]
/// # impl ProcessPodcast { async fn handle(self) {} }
/// use laravel::time::ToSpan;
///
/// # async fn example() -> laravel::Result<()> {
/// ProcessPodcast { podcast_id: 42 }.dispatch().await?;
/// ProcessPodcast { podcast_id: 42 }
///     .dispatch()
///     .on_connection("database")
///     .on_queue("podcasts")
///     .delay(10.minutes())
///     .await?;
/// # Ok(()) }
/// ```
#[must_use = "a job is dispatched only when the dispatch is awaited"]
pub struct PendingDispatch<J> {
    job: J,
    connection: Option<String>,
    queue: Option<String>,
    delay: Option<Delay>,
    group: Option<String>,
    deduplication_id: Option<String>,
    caller: &'static Location<'static>,
}

impl<J: Job> PendingDispatch<J> {
    #[track_caller]
    pub(super) fn new(job: J) -> Self {
        Self {
            job,
            connection: None,
            queue: None,
            delay: None,
            group: None,
            deduplication_id: None,
            caller: Location::caller(),
        }
    }

    /// Push the job to this connection rather than the default one.
    pub fn on_connection(mut self, connection: impl Into<String>) -> Self {
        self.connection = Some(connection.into());
        self
    }

    /// Push the job to this queue rather than the one its options or connection choose.
    pub fn on_queue(mut self, queue: impl Into<String>) -> Self {
        self.queue = Some(queue.into());
        self
    }

    /// Keep the job from running for a while, as `10.minutes()`, or until a time, as a
    /// [`Timestamp`]. The `sync` connection runs the job straight away regardless, and an SQS FIFO
    /// queue refuses a delayed job.
    pub fn delay(mut self, delay: impl Into<Delay>) -> Self {
        self.delay = Some(delay.into());
        self
    }

    /// Keep the job in this message group on an SQS queue. A FIFO queue runs a group's jobs one
    /// at a time, in the order they were dispatched. Other drivers ignore the group.
    pub fn on_group(mut self, group: impl Into<String>) -> Self {
        self.group = Some(group.into());
        self
    }

    /// Give the job this deduplication ID on an SQS FIFO queue, which drops any job dispatched
    /// with the same ID in the next five minutes. Other queues ignore it.
    pub fn deduplication_id(mut self, id: impl Into<String>) -> Self {
        self.deduplication_id = Some(id.into());
        self
    }

    async fn send(self) -> Result<JobId> {
        let context = Context::expect_for("laravel::queue::dispatch()", self.caller);
        let manager = QueueManager::of(context.services());
        let connection = self
            .connection
            .unwrap_or_else(|| manager.default_connection().to_owned());
        let queue = match self.queue {
            Some(queue) => queue,
            None => manager.default_queue(J::options().queue, &connection)?,
        };
        let delay = self.delay.map(|delay| delay.remaining());
        let mut payload = Payload::new(EncodedJob::new(self.job)?, &context);
        payload.group = self.group;
        payload.deduplication_id = self.deduplication_id;
        let id = payload.id;

        send(manager, payload, connection, queue, delay).await?;
        Ok(id)
    }
}

/// Send a job where it goes: to the active fake, which records it, or to its connection once the
/// current database transaction commits. A debounced job becomes the latest of its debounce ID
/// then, and waits for its `debounce_for` unless `delay` is given.
///
/// Boxed, since on the `sync` connection the job runs here, and its chain sends the next job.
pub(super) fn send(
    manager: Inject<QueueManager>,
    payload: Payload,
    connection: String,
    queue: String,
    delay: Option<Duration>,
) -> BoxFuture<'static, Result<()>> {
    let push = move || async move {
        let delay = debounce::claim(&payload, delay).await?;
        if manager.fakes.record(&payload, &connection, &queue, delay) {
            return Ok(());
        }

        let pushed = manager.push(&connection, &queue, &payload, delay).await;
        if pushed.is_err() {
            debounce::release(&payload).await;
        }
        pushed
    };
    #[cfg(feature = "database")]
    return Box::pin(crate::db::after_commit(push));
    #[cfg(not(feature = "database"))]
    Box::pin(push())
}

impl<J: Job> IntoFuture for PendingDispatch<J> {
    type Output = Result<JobId>;
    type IntoFuture = BoxFuture<'static, Result<JobId>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(self.send())
    }
}

/// Run a job straight away in this process, rather than queueing it, and return its error.
///
/// The job runs as a worker would run it, in a fresh context of the application with the
/// dispatching context's values. A failure runs its `failed` hook. Unlike a dispatch, this
/// doesn't wait for a database transaction to commit, and doesn't debounce the job.
pub(super) async fn run_now<J: Job>(job: J, caller: &'static Location<'static>) -> Result<()> {
    let context = Context::expect_for("laravel::queue::dispatch_sync()", caller);
    let manager = QueueManager::of(context.services());
    let queue = J::options().queue.unwrap_or("default");
    let mut payload = Payload::new(EncodedJob::new(job)?, &context);
    payload.debounce_id = None;
    if manager.fakes.record(&payload, "sync", queue, Duration::ZERO) {
        return Ok(());
    }

    payload.run_once("sync", queue).await
}

/// How long a dispatched job waits before it may run: for a while, or until a time.
///
/// Spans such as `10.minutes()`, durations and timestamps convert into one.
#[derive(Debug, Clone, PartialEq)]
pub struct Delay(Kind);

#[derive(Debug, Clone, PartialEq)]
enum Kind {
    For(Duration),
    Until(Timestamp),
}

impl Delay {
    /// How long is left to wait, from now on the application's clock.
    pub(super) fn remaining(&self) -> Duration {
        match &self.0 {
            Kind::For(duration) => *duration,
            Kind::Until(time) => {
                let now = Timestamp::try_from(crate::clock::system_now()).unwrap_or(Timestamp::UNIX_EPOCH);

                Duration::try_from(time.duration_since(now)).unwrap_or(Duration::ZERO)
            }
        }
    }
}

impl From<Span> for Delay {
    fn from(span: Span) -> Self {
        Self(Kind::For(crate::clock::exact_duration(span)))
    }
}

impl From<SignedDuration> for Delay {
    fn from(duration: SignedDuration) -> Self {
        Self(Kind::For(Duration::try_from(duration).unwrap_or(Duration::ZERO)))
    }
}

impl From<Duration> for Delay {
    fn from(duration: Duration) -> Self {
        Self(Kind::For(duration))
    }
}

impl From<Timestamp> for Delay {
    fn from(time: Timestamp) -> Self {
        Self(Kind::Until(time))
    }
}

impl From<Zoned> for Delay {
    fn from(time: Zoned) -> Self {
        Self(Kind::Until(time.timestamp()))
    }
}

impl From<&Zoned> for Delay {
    fn from(time: &Zoned) -> Self {
        Self(Kind::Until(time.timestamp()))
    }
}
