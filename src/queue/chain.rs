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
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Link {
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

/// One or more jobs to add to a chain, in order: a job, a tuple of jobs of any types, or a `Vec`
/// or array of jobs of one type.
///
/// [`queue::chain`](super::chain), [`PendingChain::then`], [`PendingChain::catch`],
/// [`Attempt::prepend_to_chain`](super::Attempt::prepend_to_chain) and
/// [`Attempt::append_to_chain`](super::Attempt::append_to_chain) take it.
///
/// ```no_run
/// # #[derive(serde::Serialize, serde::Deserialize)] pub struct ShipOrder { pub id: i64 }
/// # #[laravel::queue::job] impl ShipOrder { async fn handle(self) {} }
/// # #[derive(serde::Serialize, serde::Deserialize)] pub struct RecordShipment { pub id: i64 }
/// # #[laravel::queue::job] impl RecordShipment { async fn handle(self) {} }
/// # #[derive(serde::Serialize, serde::Deserialize)] pub struct NotifyBuyer { pub id: i64 }
/// # #[laravel::queue::job] impl NotifyBuyer { async fn handle(self) {} }
/// use laravel::queue;
///
/// # async fn example(id: i64, buyers: Vec<i64>) -> laravel::Result<()> {
/// queue::chain((ShipOrder { id }, RecordShipment { id }))
///     .then(buyers.into_iter().map(|id| NotifyBuyer { id }).collect::<Vec<_>>())
///     .await?;
/// # Ok(()) }
/// ```
pub trait IntoJobs: sealed::Sealed {
    /// Encode the jobs, in order.
    #[doc(hidden)]
    fn into_links(self) -> Result<Vec<Link>>;
}

impl<J: Job> sealed::Sealed for J {}

impl<J: Job> IntoJobs for J {
    fn into_links(self) -> Result<Vec<Link>> {
        Ok(vec![Link::new(self)?])
    }
}

impl<J: Job> sealed::Sealed for Vec<J> {}

impl<J: Job> IntoJobs for Vec<J> {
    fn into_links(self) -> Result<Vec<Link>> {
        self.into_iter().map(Link::new).collect()
    }
}

impl<J: Job, const N: usize> sealed::Sealed for [J; N] {}

impl<J: Job, const N: usize> IntoJobs for [J; N] {
    fn into_links(self) -> Result<Vec<Link>> {
        self.into_iter().map(Link::new).collect()
    }
}

macro_rules! tuple_jobs {
    ($($name:ident),+) => {
        impl<$($name: Job),+> sealed::Sealed for ($($name,)+) {}

        impl<$($name: Job),+> IntoJobs for ($($name,)+) {
            #[expect(non_snake_case, reason = "the bindings reuse the type parameters' names")]
            fn into_links(self) -> Result<Vec<Link>> {
                let ($($name,)+) = self;
                Ok(vec![$(Link::new($name)?),+])
            }
        }
    };
}

tuple_jobs!(A);
tuple_jobs!(A, B);
tuple_jobs!(A, B, C);
tuple_jobs!(A, B, C, D);
tuple_jobs!(A, B, C, D, E);
tuple_jobs!(A, B, C, D, E, F);
tuple_jobs!(A, B, C, D, E, F, G);
tuple_jobs!(A, B, C, D, E, F, G, H);
tuple_jobs!(A, B, C, D, E, F, G, H, I);
tuple_jobs!(A, B, C, D, E, F, G, H, I, K);
tuple_jobs!(A, B, C, D, E, F, G, H, I, K, L);
tuple_jobs!(A, B, C, D, E, F, G, H, I, K, L, M);

mod sealed {
    pub trait Sealed {}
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
/// queue::chain((ProcessPodcast { podcast_id }, OptimizePodcast { podcast_id }))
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
    pub(super) fn new(jobs: impl IntoJobs) -> Self {
        let chain = Self {
            jobs: Vec::new(),
            connection: None,
            queue: None,
            delay: None,
            catch: Vec::new(),
            error: None,
            caller: Location::caller(),
        };

        chain.then(jobs)
    }

    /// Run `jobs`, in order, once the jobs before them have succeeded: a job, a tuple of jobs, or
    /// a `Vec` or array of jobs of one type.
    pub fn then(mut self, jobs: impl IntoJobs) -> Self {
        match jobs.into_links() {
            Ok(links) => self.jobs.extend(links),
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

    /// Dispatch `jobs` if a job in the chain fails for good, after which the chain stops. They go
    /// where the chain's jobs go: to the chain's connection and queue, if it has them. Further
    /// calls add more jobs.
    pub fn catch(mut self, jobs: impl IntoJobs) -> Self {
        match jobs.into_links() {
            Ok(links) => self.catch.extend(links),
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
        let Some(first) = jobs.next() else {
            return Err(Error::msg(500, "The chain has no jobs to dispatch"));
        };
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
