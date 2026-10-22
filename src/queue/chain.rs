//! Chains: jobs that run one after another, each dispatched once the one before it succeeds.

use std::future::IntoFuture;
use std::panic::Location;
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::dispatch::{Delay, send};
use super::job::Registered;
use super::payload::Payload;
use super::{Job, JobId, QueueManager};
use crate::context::Context;
use crate::{Error, Result};

/// A job waiting in a chain for its turn: its name and data, as its payload will hold them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Link {
    pub(crate) job: String,
    pub(crate) data: Value,
    /// The job's debounce ID, when it's debounced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) debounce_id: Option<String>,
}

impl Link {
    /// Encode a job to wait in a chain, or to be dispatched.
    pub(crate) fn new<J: Job>(job: J) -> Result<Self> {
        let debounce_id = J::options().debounce_for.map(|_| job.debounce_id());
        let data = serde_json::to_value(job)
            .map_err(|error| Error::msg(500, format!("The job [{}] couldn't be encoded: {error}", J::NAME)))?;

        Ok(Self {
            job: J::NAME.to_owned(),
            data,
            debounce_id,
        })
    }
}

/// The rest of a job's chain, kept in its payload: the jobs still to run, the connection and
/// queue they go to, and the jobs to dispatch if one of them fails for good.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Chain {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) jobs: Vec<Link>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) connection: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) queue: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) catch: Vec<Link>,
}

impl Chain {
    pub(crate) fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Dispatch `job` from `context`, carrying this chain as the rest of it.
    pub(crate) async fn dispatch(self, job: Link, context: &Context, delay: Option<Duration>) -> Result<JobId> {
        let manager = QueueManager::of(context.services());
        let (connection, queue) = self.route(&manager, &job.job)?;
        let mut payload = Payload::new(job, context)?;
        payload.chain = self;
        let id = payload.id;

        send(manager, payload, connection, queue, delay).await?;
        Ok(id)
    }

    /// Dispatch one of the chain's catch jobs from `context`, on its own.
    pub(crate) async fn dispatch_catch(&self, job: Link, context: &Context) -> Result<()> {
        let manager = QueueManager::of(context.services());
        let (connection, queue) = self.route(&manager, &job.job)?;
        let payload = Payload::new(job, context)?;

        send(manager, payload, connection, queue, None).await
    }

    /// The connection and queue a job of this chain goes to: the chain's, or else the job's own
    /// and the default connection's.
    fn route(&self, manager: &QueueManager, job: &str) -> Result<(String, String)> {
        let connection = self
            .connection
            .clone()
            .unwrap_or_else(|| manager.default_connection().to_owned());
        let queue = match &self.queue {
            Some(queue) => queue.clone(),
            None => {
                let own = Registered::find(job)
                    .ok()
                    .and_then(|registered| registered.options().queue);
                manager.default_queue(own, &connection)?
            }
        };

        Ok((connection, queue))
    }
}

/// A chain of jobs on its way to the queue. Await it to dispatch its first job.
///
/// The queue dispatches each job once the job before it succeeds or deletes itself. A job that
/// releases itself runs again before the chain continues. A job that fails for good stops the
/// chain, and the queue dispatches the chain's [`catch`](Self::catch) jobs. Inside a database
/// transaction, the chain waits for the transaction to commit, as a [`dispatch`](super::dispatch)
/// does.
///
/// ```no_run
/// # #[derive(serde::Serialize, serde::Deserialize)] pub struct ProcessPodcast { pub podcast_id: i64 }
/// # #[laravel::queue::job] impl ProcessPodcast { async fn handle(self) {} }
/// # #[derive(serde::Serialize, serde::Deserialize)] pub struct OptimizePodcast { pub podcast_id: i64 }
/// # #[laravel::queue::job] impl OptimizePodcast { async fn handle(self) {} }
/// # #[derive(serde::Serialize, serde::Deserialize)] pub struct ReleasePodcast { pub podcast_id: i64 }
/// # #[laravel::queue::job] impl ReleasePodcast { async fn handle(self) {} }
/// # #[derive(serde::Serialize, serde::Deserialize)] pub struct PodcastFailed { pub podcast_id: i64 }
/// # #[laravel::queue::job] impl PodcastFailed { async fn handle(self) {} }
/// use laravel::queue;
///
/// # async fn example(podcast_id: i64) -> laravel::Result<()> {
/// queue::chain(ProcessPodcast { podcast_id })
///     .then(OptimizePodcast { podcast_id })
///     .then(ReleasePodcast { podcast_id })
///     .on_queue("podcasts")
///     .catch(PodcastFailed { podcast_id })
///     .await?;
/// # Ok(()) }
/// ```
#[must_use = "a chain is dispatched only when it's awaited"]
pub struct PendingChain {
    jobs: Vec<Link>,
    connection: Option<String>,
    queue: Option<String>,
    delay: Option<Delay>,
    catch: Vec<Link>,
    /// The first job that couldn't be encoded, returned when the chain is awaited.
    error: Option<Error>,
    caller: &'static Location<'static>,
}

impl PendingChain {
    #[track_caller]
    pub(super) fn new<J: Job>(job: J) -> Self {
        let chain = Self {
            jobs: Vec::new(),
            connection: None,
            queue: None,
            delay: None,
            catch: Vec::new(),
            error: None,
            caller: Location::caller(),
        };

        chain.then(job)
    }

    /// Run `job` once the jobs before it have succeeded.
    pub fn then<J: Job>(mut self, job: J) -> Self {
        match Link::new(job) {
            Ok(link) => self.jobs.push(link),
            Err(error) => {
                self.error.get_or_insert(error);
            }
        }
        self
    }

    /// Push every job in the chain to this connection rather than the default one.
    pub fn on_connection(mut self, connection: impl Into<String>) -> Self {
        self.connection = Some(connection.into());
        self
    }

    /// Push every job in the chain to this queue, rather than the one each job's options or
    /// connection choose.
    pub fn on_queue(mut self, queue: impl Into<String>) -> Self {
        self.queue = Some(queue.into());
        self
    }

    /// Keep the chain's first job from running for a while, as `10.minutes()`, or until a time.
    /// The jobs after it run as soon as the job before them finishes.
    pub fn delay(mut self, delay: impl Into<Delay>) -> Self {
        self.delay = Some(delay.into());
        self
    }

    /// Dispatch `job` if a job in the chain fails for good, after which the chain stops. It goes
    /// where the chain's jobs go: to the chain's connection and queue, if it has them. Further
    /// calls add more jobs.
    pub fn catch<J: Job>(mut self, job: J) -> Self {
        match Link::new(job) {
            Ok(link) => self.catch.push(link),
            Err(error) => {
                self.error.get_or_insert(error);
            }
        }
        self
    }

    async fn send(self) -> Result<JobId> {
        if let Some(error) = self.error {
            return Err(error);
        }
        let context = Context::expect_for("laravel::queue::chain()", self.caller);
        let delay = self.delay.map(|delay| delay.remaining());
        let mut jobs = self.jobs.into_iter();
        let first = jobs.next().expect("a chain starts with the job `chain` was given");
        let rest = Chain {
            jobs: jobs.collect(),
            connection: self.connection,
            queue: self.queue,
            catch: self.catch,
        };

        rest.dispatch(first, &context, delay).await
    }
}

impl IntoFuture for PendingChain {
    type Output = Result<JobId>;
    type IntoFuture = BoxFuture<'static, Result<JobId>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(self.send())
    }
}
