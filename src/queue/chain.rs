//! Chains: jobs that run one after another, each dispatched once the one before it succeeds.

use std::future::IntoFuture;
use std::panic::Location;
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::batch::{BatchId, BatchSpec, Batched};
use super::dispatch::{Delay, send};
use super::job::Registered;
use super::payload::Payload;
use super::{Job, JobId, QueueManager};
use crate::config::queue::ConnectionConfig;
use crate::context::Context;
use crate::{Error, Result};

/// A job encoded for its payload: its ID, name and data. The ID is chosen when the job is
/// encoded, so a job waiting in a chain or a batch is known by it before it's dispatched.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EncodedJob {
    pub(crate) id: JobId,
    pub(crate) job: String,
    pub(crate) data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) debounce_id: Option<String>,
}

impl EncodedJob {
    pub(crate) fn new<J: Job>(job: J) -> Result<Self> {
        let debounce_id = J::options().debounce_for.map(|_| job.debounce_id());
        let data = serde_json::to_value(job)
            .map_err(|error| Error::msg(500, format!("The job [{}] couldn't be encoded: {error}", J::NAME)))?;

        Ok(Self {
            id: JobId::generate()?,
            job: J::NAME.to_owned(),
            data,
            debounce_id,
        })
    }
}

/// A step waiting in a chain for its turn: a job, or a batch whose jobs all run before the chain
/// goes on.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Link {
    Job(EncodedJob),
    Batch { batch: Box<BatchSpec> },
}

impl Link {
    pub(crate) fn new<J: Job>(job: J) -> Result<Self> {
        EncodedJob::new(job).map(Self::Job)
    }

    /// The job's name, or `batch` for a batch.
    pub(crate) fn name(&self) -> &str {
        match self {
            Self::Job(job) => &job.job,
            Self::Batch { .. } => "batch",
        }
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

pub(super) mod sealed {
    pub trait Sealed {}
}

/// The rest of a job's chain, kept in its payload: the jobs still to run, the connection and
/// queue they go to, and the jobs to dispatch if one of them fails for good.
#[doc(hidden)]
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Chain {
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

    /// Dispatch `job` from `context`, carrying this chain as the rest of it. The job, like the
    /// rest of the chain, belongs to the batch `member_of` names.
    pub(crate) async fn dispatch(
        self,
        job: EncodedJob,
        context: &Context,
        delay: Option<Duration>,
        member_of: Option<BatchId>,
    ) -> Result<JobId> {
        let manager = QueueManager::of(context.services());
        let (payload, connection, queue) = self.into_payload(&manager, job, context, member_of)?;
        let id = payload.id;

        send(manager, payload, connection, queue, delay).await?;
        Ok(id)
    }

    /// The payload of `job` carrying this chain as the rest of it, with the connection and queue
    /// it goes to.
    fn into_payload(
        self,
        manager: &QueueManager,
        job: EncodedJob,
        context: &Context,
        member_of: Option<BatchId>,
    ) -> Result<(Payload, String, String)> {
        let (connection, queue) = self.route(manager, &job.job)?;
        let mut payload = Payload::new(job, context);
        payload.batch = member_of.map(Batched::Member);
        payload.chain = self;

        Ok((payload, connection, queue))
    }

    /// The payload of the chain's next step, with the connection and queue it goes to, when that
    /// step can be pushed together with others: a job that isn't debounced, for a connection
    /// other than `sync`. Otherwise, the chain is given back, to dispatch on its own.
    pub(crate) fn into_bulk_payload(
        mut self,
        manager: &QueueManager,
        context: &Context,
        member_of: Option<BatchId>,
    ) -> Result<Result<(Payload, String, String), Self>> {
        if self.jobs.is_empty() {
            return Ok(Err(self));
        }
        let job = match self.jobs.remove(0) {
            Link::Job(job) if job.debounce_id.is_none() => job,
            link => {
                self.jobs.insert(0, link);
                return Ok(Err(self));
            }
        };
        let (connection, _) = self.route(manager, &job.job)?;
        if matches!(manager.connection(&connection)?, ConnectionConfig::Sync) {
            self.jobs.insert(0, Link::Job(job));
            return Ok(Err(self));
        }

        self.into_payload(manager, job, context, member_of).map(Ok)
    }

    /// Dispatch the chain's next step from `context`, carrying the rest of the chain: its next
    /// job, or its next batch, which dispatches the rest once it finishes. Does nothing when no
    /// step is left.
    pub(crate) fn dispatch_next(
        mut self,
        context: &Context,
        member_of: Option<BatchId>,
    ) -> BoxFuture<'static, Result<()>> {
        let context = context.clone();

        Box::pin(async move {
            if self.jobs.is_empty() {
                return Ok(());
            }

            match self.jobs.remove(0) {
                Link::Job(job) => self.dispatch(job, &context, None, member_of).await.map(drop),
                Link::Batch { batch } => batch.dispatch(context, Some((self, member_of))).await.map(drop),
            }
        })
    }

    /// Dispatch one of the chain's catch jobs from `context`, on its own.
    pub(crate) async fn dispatch_catch(&self, job: Link, context: &Context) -> Result<()> {
        let job = match job {
            Link::Job(job) => job,
            Link::Batch { batch } => return batch.dispatch(context.clone(), None).await.map(drop),
        };
        let manager = QueueManager::of(context.services());
        let (connection, queue) = self.route(&manager, &job.job)?;
        let payload = Payload::new(job, context);

        send(manager, payload, connection, queue, None).await
    }

    /// The IDs its steps are counted by in the batch the chain belongs to: each job's, and each
    /// batch's, which counts as one job of that batch.
    pub(crate) fn member_ids(&self) -> impl Iterator<Item = uuid::Uuid> + '_ {
        self.jobs.iter().map(|link| match link {
            Link::Job(job) => job.id.into_uuid(),
            Link::Batch { batch } => batch.id.into_uuid(),
        })
    }

    /// The connection and queue a job of this chain goes to: the chain's, or else the job's own
    /// and the default connection's.
    pub(crate) fn route(&self, manager: &QueueManager, job: &str) -> Result<(String, String)> {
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

    /// The chain as it waits in a batch, with every job, the first included, in `jobs`.
    ///
    /// # Errors
    ///
    /// Fails when a job couldn't be encoded, the chain has no jobs, or it has a delay, which
    /// only a dispatched chain can have.
    pub(super) fn into_chain(self) -> Result<Chain> {
        if let Some(error) = self.error {
            return Err(error);
        }
        if self.jobs.is_empty() {
            return Err(Error::msg(500, "The chain has no jobs to dispatch"));
        }
        if self.delay.is_some() {
            return Err(Error::msg(500, "A chain in a batch can't have a delay"));
        }

        Ok(Chain {
            jobs: self.jobs,
            connection: self.connection,
            queue: self.queue,
            catch: self.catch,
        })
    }

    async fn send(self) -> Result<JobId> {
        if let Some(error) = self.error {
            return Err(error);
        }
        let context = Context::expect_for("laravel::queue::chain()", self.caller);
        let delay = self.delay.map(|delay| delay.remaining());
        let mut jobs = self.jobs.into_iter();
        let first = match jobs.next() {
            Some(Link::Job(first)) => first,
            Some(Link::Batch { .. }) => {
                return Err(Error::msg(
                    500,
                    "A chain must start with a job, not a batch: dispatch the batch on its own, or start the chain with a job",
                ));
            }
            None => return Err(Error::msg(500, "The chain has no jobs to dispatch")),
        };
        let rest = Chain {
            jobs: jobs.collect(),
            connection: self.connection,
            queue: self.queue,
            catch: self.catch,
        };

        rest.dispatch(first, &context, delay, None).await
    }
}

impl IntoFuture for PendingChain {
    type Output = Result<JobId>;
    type IntoFuture = BoxFuture<'static, Result<JobId>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(self.send())
    }
}
