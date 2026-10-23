//! Batches: jobs that run side by side, and jobs dispatched once they've all run.
//!
//! A batch keeps a row with its counts, and a row for each of its jobs with how that job ended.
//! Recording a job's outcome changes its own row from `pending` first, so a job that runs twice
//! is counted once. The update that takes the batch over a threshold, such as its last pending
//! job, dispatches the batch's `then`, `catch` and `finally` jobs.

#[cfg(feature = "database")]
pub(crate) mod store;

use std::fmt;
use std::future::IntoFuture;
use std::panic::Location;
use std::str::FromStr;
use std::time::Duration;

use futures_util::future::BoxFuture;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use super::chain::{Chain, IntoJobs, Link};
use super::payload::Payload;
use super::{Job, JobId, QueueManager};
use crate::config::queue::ConnectionConfig;
use crate::context::Context;
use crate::{Error, Result};

#[cfg(feature = "database")]
use self::store::Store;
#[cfg(not(feature = "database"))]
use self::unsupported::Store;

/// A batch's unique ID: a time-ordered UUID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BatchId(uuid::Uuid);

impl BatchId {
    /// A new ID, ordered by the time it's generated.
    pub(crate) fn generate() -> Result<Self> {
        super::job::time_ordered_uuid().map(Self)
    }

    pub(crate) const fn into_uuid(self) -> uuid::Uuid {
        self.0
    }
}

impl fmt::Display for BatchId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.hyphenated().fmt(f)
    }
}

impl FromStr for BatchId {
    type Err = uuid::Error;

    fn from_str(id: &str) -> Result<Self, Self::Err> {
        id.parse().map(Self)
    }
}

/// How a job belongs to a batch: as one of its jobs, or as one of the jobs it dispatched once
/// its jobs had run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Batched {
    Member(BatchId),
    Callback(BatchId),
}

impl Batched {
    pub(crate) const fn id(self) -> BatchId {
        match self {
            Self::Member(id) | Self::Callback(id) => id,
        }
    }

    pub(crate) const fn member(self) -> Option<BatchId> {
        match self {
            Self::Member(id) => Some(id),
            Self::Callback(_) => None,
        }
    }
}

/// Where a batch's jobs go, and what it dispatches once they've run, as its row keeps them.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Options {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) connection: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) queue: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) allow_failures: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) then: Vec<Link>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) catch: Vec<Link>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) finally: Vec<Link>,
    /// The rest of the chain the batch is a step of, which goes on once the batch finishes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) continuation: Option<Continuation>,
}

/// The rest of a chain after a batch, and the batch that chain belongs to, if any.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Continuation {
    pub(crate) chain: Chain,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) member_of: Option<BatchId>,
}

/// A batch waiting to be dispatched: its ID, name, jobs and options. Each of its jobs is a chain,
/// most often of one job.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BatchSpec {
    pub(crate) id: BatchId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) name: Option<String>,
    pub(crate) jobs: Vec<Chain>,
    #[serde(default)]
    pub(crate) options: Options,
}

impl BatchSpec {
    /// The IDs of every job in the batch, including the later jobs of its chains.
    pub(crate) fn member_ids(&self) -> Vec<uuid::Uuid> {
        self.jobs.iter().flat_map(Chain::member_ids).collect()
    }

    /// Store the batch, then dispatch its jobs from `context`. A batch that's a step of a chain
    /// carries the rest of that chain, and the batch that chain belongs to.
    ///
    /// Dispatching a batch that's already stored does nothing, so a chain dispatching it twice
    /// doesn't run its jobs twice. If a job can't be dispatched, the batch is cancelled, and the
    /// jobs that weren't dispatched count as skipped. The error is returned, or reported for a
    /// batch that's a step of a chain, since the cancelled batch stops the chain itself.
    pub(crate) fn dispatch(
        mut self,
        context: Context,
        continuation: Option<(Chain, Option<BatchId>)>,
    ) -> BoxFuture<'static, Result<BatchId>> {
        Box::pin(async move {
            let manager = QueueManager::of(context.services());
            let id = self.id;
            if manager.fakes.record_batch(&self) {
                return Ok(id);
            }

            let store = Store::open(&manager)?;
            let continues = continuation.is_some();
            self.options.continuation = continuation.map(|(chain, member_of)| Continuation { chain, member_of });
            match store.create(&self).await? {
                Created::Already => return Ok(id),
                Created::Empty(reached) => {
                    fire(id, *reached, &context).await;
                    return Ok(id);
                }
                Created::Pending => {}
            }

            let options = self.options.clone();
            match push(&manager, &store, id, &options, self.jobs, &context).await {
                Err(error) if continues => context.report(error),
                pushed => pushed?,
            }
            Ok(id)
        })
    }
}

/// Dispatch a batch's jobs, each a chain, to the batch's connection and queue if it has them.
///
/// Consecutive jobs for the same connection and queue are pushed together with the driver's
/// [`bulk`](super::Driver::bulk). A job that's debounced, on the `sync` connection, or a batch
/// is dispatched on its own. A job on the `sync` connection runs as it's dispatched, and its
/// failure is already recorded, so its error is reported. Any other error cancels the batch,
/// skips the jobs not known to be dispatched and is returned.
async fn push(
    manager: &QueueManager,
    store: &Store,
    id: BatchId,
    options: &Options,
    jobs: Vec<Chain>,
    context: &Context,
) -> Result<()> {
    let mut jobs = jobs.into_iter();
    let mut bulk = Bulk::default();
    while let Some(mut chain) = jobs.next() {
        if options.connection.is_some() {
            chain.connection.clone_from(&options.connection);
        }
        if options.queue.is_some() {
            chain.queue.clone_from(&options.queue);
        }
        let members: Vec<_> = chain.member_ids().collect();

        let chain = match chain.into_bulk_payload(manager, context, Some(id)) {
            Ok(Ok((payload, connection, queue))) => {
                if manager.fakes.record(&payload, &connection, &queue, Duration::ZERO) {
                    continue;
                }
                if !bulk.goes_to(&connection, &queue) {
                    if let Err((error, unpushed)) = bulk.flush(context).await {
                        return skip(store, id, error, [unpushed, members], jobs, context).await;
                    }
                    bulk = Bulk::new(connection, queue);
                }
                bulk.add(payload, members);
                continue;
            }
            Ok(Err(chain)) => chain,
            Err(error) => {
                let waiting = std::mem::take(&mut bulk.members);
                return skip(store, id, error, [waiting, members], jobs, context).await;
            }
        };

        if let Err((error, unpushed)) = bulk.flush(context).await {
            return skip(store, id, error, [unpushed, members], jobs, context).await;
        }
        let connection = chain
            .connection
            .clone()
            .unwrap_or_else(|| manager.default_connection().to_owned());
        let Err(error) = chain.dispatch_next(context, Some(id)).await else {
            continue;
        };
        if matches!(manager.connection(&connection), Ok(ConnectionConfig::Sync)) {
            context.report(error);
            continue;
        }

        return skip(store, id, error, [members, Vec::new()], jobs, context).await;
    }

    match bulk.flush(context).await {
        Ok(()) => Ok(()),
        Err((error, unpushed)) => skip(store, id, error, [unpushed, Vec::new()], jobs, context).await,
    }
}

/// Cancel a batch whose job couldn't be dispatched, skip the `unpushed` members and the jobs of
/// every chain in `rest`, and return `error`.
async fn skip(
    store: &Store,
    id: BatchId,
    error: Error,
    unpushed: [Vec<uuid::Uuid>; 2],
    rest: impl Iterator<Item = Chain>,
    context: &Context,
) -> Result<()> {
    store.cancel(id).await?;
    let unpushed: Vec<_> = unpushed
        .into_iter()
        .flatten()
        .chain(rest.flat_map(|chain| chain.member_ids().collect::<Vec<_>>()))
        .collect();
    if let Some((first, rest)) = unpushed.split_first() {
        record(id, *first, Ended::Skipped, rest.to_vec(), Vec::new(), context.clone()).await?;
    }

    Err(error)
}

/// A batch's jobs waiting to be pushed together to one queue of one connection.
#[derive(Default)]
struct Bulk {
    /// The connection and queue, once a job is waiting.
    target: Option<(String, String)>,
    payloads: Vec<Payload>,
    members: Vec<uuid::Uuid>,
}

impl Bulk {
    fn new(connection: String, queue: String) -> Self {
        Self {
            target: Some((connection, queue)),
            ..Self::default()
        }
    }

    fn goes_to(&self, connection: &str, queue: &str) -> bool {
        self.target
            .as_ref()
            .is_some_and(|(own_connection, own_queue)| own_connection == connection && own_queue == queue)
    }

    fn add(&mut self, payload: Payload, members: Vec<uuid::Uuid>) {
        self.payloads.push(payload);
        self.members.extend(members);
    }

    /// Push the waiting jobs, once the current database transaction commits. A failure returns
    /// the waiting jobs' members, since the driver may have stored only some of them.
    async fn flush(&mut self, context: &Context) -> Result<(), (Error, Vec<uuid::Uuid>)> {
        let Some((connection, queue)) = self.target.take() else {
            return Ok(());
        };
        let payloads = std::mem::take(&mut self.payloads);
        let members = std::mem::take(&mut self.members);
        let manager = QueueManager::of(context.services());
        let push = move || async move { manager.bulk(&connection, &queue, &payloads).await };

        #[cfg(feature = "database")]
        let pushed = crate::db::after_commit(push).await;
        #[cfg(not(feature = "database"))]
        let pushed = push().await;

        pushed.map_err(|error| (error, members))
    }
}

/// The result of storing a batch.
#[cfg_attr(
    not(feature = "database"),
    expect(dead_code, reason = "only the database store creates batches")
)]
pub(crate) enum Created {
    /// The batch was stored before, by an earlier dispatch.
    Already,
    /// The batch has no jobs, so it finished as it was stored.
    Empty(Box<Reached>),
    /// The batch's jobs are waiting to be dispatched.
    Pending,
}

/// How one of a batch's jobs ended, as its row keeps it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ended {
    Succeeded,
    Failed,
    /// It didn't run, or its chain stopped before it, so it counts as done without succeeding.
    Skipped,
}

/// What recording a job's outcome made of its batch: the thresholds it crossed, and the options
/// that say what to dispatch for them.
#[derive(Debug)]
pub(crate) struct Reached {
    pub(crate) then: bool,
    pub(crate) catch: bool,
    pub(crate) finally: bool,
    pub(crate) cancelled: bool,
    pub(crate) options: Options,
}

/// What a run asked of its batch: jobs to add, whether to cancel it, and the jobs it added to its
/// chain, which the chain dispatches.
#[derive(Debug, Default)]
pub(crate) struct BatchChanges {
    pub(crate) added: Vec<Chain>,
    pub(crate) cancel: bool,
    pub(crate) chained: Vec<uuid::Uuid>,
}

/// Apply what a run of one of the batch's jobs asked of the batch, then record how the run ended. A job that
/// didn't succeed stops its chain, so the rest of the chain counts as skipped, until a retry of the
/// job succeeds.
///
/// Jobs the run added, to the batch or to its chain, join the batch before or as the run is
/// recorded, so the batch can't finish first. They join only when the run succeeded.
pub(crate) fn settle(
    id: BatchId,
    job: JobId,
    ended: Option<Ended>,
    rest: &Chain,
    changes: BatchChanges,
    context: &Context,
) -> BoxFuture<'static, Result<()>> {
    let rest: Vec<_> = rest.member_ids().collect();
    let context = context.clone();

    Box::pin(async move {
        if changes.cancel {
            Store::open(&QueueManager::of(context.services()))?.cancel(id).await?;
        }
        let Some(ended) = ended else {
            return Ok(());
        };
        if ended == Ended::Succeeded && !changes.added.is_empty() {
            add(id, changes.added, &context).await?;
        }

        record(id, job.into_uuid(), ended, rest, changes.chained, context).await
    })
}

/// Add jobs to a running batch: count them in, then dispatch them where the batch's jobs go.
async fn add(id: BatchId, jobs: Vec<Chain>, context: &Context) -> Result<()> {
    let manager = QueueManager::of(context.services());
    let store = Store::open(&manager)?;
    let members: Vec<_> = jobs.iter().flat_map(Chain::member_ids).collect();
    let options = store.add(id, &members).await?;

    push(&manager, &store, id, &options, jobs, context).await
}

/// Record how one of the batch's jobs ended, with the rest of its chain and the jobs it added to
/// the chain, then dispatch what the thresholds it crossed call for.
fn record(
    id: BatchId,
    member: uuid::Uuid,
    ended: Ended,
    rest: Vec<uuid::Uuid>,
    joined: Vec<uuid::Uuid>,
    context: Context,
) -> BoxFuture<'static, Result<()>> {
    Box::pin(async move {
        let store = Store::open(&QueueManager::of(context.services()))?;
        if let Some(reached) = store.record(id, member, ended, &rest, &joined).await? {
            fire(id, reached, &context).await;
        }

        Ok(())
    })
}

/// Dispatch a batch's `catch`, `then` and `finally` jobs for the thresholds it crossed, then go on
/// with the chain it's a step of. A job that can't be dispatched is reported.
async fn fire(id: BatchId, reached: Reached, context: &Context) {
    let Reached {
        then,
        catch,
        finally,
        cancelled,
        options,
    } = reached;
    let callbacks = [
        (catch, &options.catch),
        (then, &options.then),
        (finally, &options.finally),
    ];
    for job in callbacks
        .into_iter()
        .filter(|(crossed, _)| *crossed)
        .flat_map(|(_, jobs)| jobs)
    {
        if let Err(error) = dispatch_callback(id, job.clone(), &options, context).await {
            context.report(error);
        }
    }

    if finally
        && let Some(continuation) = options.continuation
        && let Err(error) = go_on(id, continuation, cancelled, context).await
    {
        context.report(error);
    }
}

/// Dispatch one of a batch's `then`, `catch` or `finally` jobs, where the batch's jobs go.
async fn dispatch_callback(id: BatchId, job: Link, options: &Options, context: &Context) -> Result<()> {
    let route = Chain {
        connection: options.connection.clone(),
        queue: options.queue.clone(),
        ..Chain::default()
    };
    let job = match job {
        Link::Job(job) => job,
        Link::Batch { batch } => return batch.dispatch(context.clone(), None).await.map(drop),
    };
    let manager = QueueManager::of(context.services());
    let (connection, queue) = route.route(&manager, &job.job)?;
    let mut payload = super::Payload::new(job, context);
    payload.batch = Some(Batched::Callback(id));

    super::dispatch::send(manager, payload, connection, queue, None).await
}

/// Once a batch that's a step of a chain finishes, go on with the chain: dispatch its next step,
/// or its catch jobs if the batch was cancelled. If the chain belongs to a batch itself, this
/// batch counts as one of that batch's jobs.
async fn go_on(id: BatchId, continuation: Continuation, cancelled: bool, context: &Context) -> Result<()> {
    let Continuation { chain, member_of } = continuation;
    if cancelled {
        for job in chain.catch.iter().cloned() {
            if let Err(error) = chain.dispatch_catch(job, context).await {
                context.report(error);
            }
        }
        let Some(outer) = member_of else {
            return Ok(());
        };

        return record(
            outer,
            id.into_uuid(),
            Ended::Failed,
            chain.member_ids().collect(),
            Vec::new(),
            context.clone(),
        )
        .await;
    }

    chain.dispatch_next(context, member_of).await?;
    match member_of {
        Some(outer) => {
            record(
                outer,
                id.into_uuid(),
                Ended::Succeeded,
                Vec::new(),
                Vec::new(),
                context.clone(),
            )
            .await
        }
        None => Ok(()),
    }
}

/// Whether a batch has been cancelled, so its jobs are skipped. A batch that no longer exists,
/// such as one that was pruned, isn't.
pub(crate) fn is_cancelled(id: BatchId) -> BoxFuture<'static, Result<bool>> {
    let manager = super::manager();

    Box::pin(async move {
        Ok(Store::open(&manager)?
            .find(id)
            .await?
            .is_some_and(|batch| batch.cancelled_at.is_some()))
    })
}

/// Find a batch by its ID, to see how far along it is.
///
/// Under a [queue fake](super::fake), this returns a batch the fake recorded, with every job
/// pending.
///
/// # Errors
///
/// Fails when the batches table can't be read.
///
/// # Panics
///
/// Panics outside a request, command or [`Application::scope`](crate::Application::scope).
pub async fn find_batch(id: BatchId) -> Result<Option<Batch>> {
    let manager = crate::container::built::<QueueManager>("laravel::queue::find_batch()");
    if let Some((spec, cancelled)) = manager.fakes.find_batch(id) {
        return Ok(Some(Batch::pending(&spec, cancelled)));
    }

    Store::open(&manager)?.find(id).await
}

/// Cancel a batch: its jobs that haven't run yet are skipped, and its `then` jobs never run. Its
/// `finally` jobs run once the jobs already running finish.
///
/// Under a [queue fake](super::fake), this marks a batch the fake recorded as cancelled.
///
/// # Errors
///
/// Fails when the batches table can't be written.
///
/// # Panics
///
/// Panics outside a request, command or [`Application::scope`](crate::Application::scope).
pub async fn cancel_batch(id: BatchId) -> Result<()> {
    let manager = crate::container::built::<QueueManager>("laravel::queue::cancel_batch()");
    if manager.fakes.cancel_batch(id) {
        return Ok(());
    }

    Store::open(&manager)?.cancel(id).await
}

/// A batch as it was when it was read: its counts, and when it was created, cancelled and
/// finished.
///
/// It serializes to JSON, so a route can return it to show a batch's progress.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Batch {
    id: BatchId,
    name: Option<String>,
    total_jobs: u64,
    pending_jobs: u64,
    failed_jobs: u64,
    processed_jobs: u64,
    progress: u8,
    created_at: Timestamp,
    cancelled_at: Option<Timestamp>,
    finished_at: Option<Timestamp>,
}

impl Batch {
    pub(crate) fn new(
        id: BatchId,
        name: Option<String>,
        (total_jobs, pending_jobs, failed_jobs): (u64, u64, u64),
        created_at: Timestamp,
        cancelled_at: Option<Timestamp>,
        finished_at: Option<Timestamp>,
    ) -> Self {
        let processed_jobs = total_jobs.saturating_sub(pending_jobs);
        let progress = match total_jobs {
            0 => 0,
            total => u8::try_from((processed_jobs * 100 + total / 2) / total).unwrap_or(100),
        };

        Self {
            id,
            name,
            total_jobs,
            pending_jobs,
            failed_jobs,
            processed_jobs,
            progress,
            created_at,
            cancelled_at,
            finished_at,
        }
    }

    /// A batch a fake recorded, as it would be stored: with every job pending.
    fn pending(spec: &BatchSpec, cancelled: bool) -> Self {
        let total = u64::try_from(spec.member_ids().len()).unwrap_or(u64::MAX);
        let now = Timestamp::try_from(crate::clock::system_now()).unwrap_or(Timestamp::UNIX_EPOCH);

        Self::new(
            spec.id,
            spec.name.clone(),
            (total, total, 0),
            now,
            cancelled.then_some(now),
            None,
        )
    }

    /// The batch's ID.
    #[must_use]
    pub const fn id(&self) -> BatchId {
        self.id
    }

    /// The name the batch was dispatched with, if any.
    #[must_use]
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// How many jobs the batch has, including the later jobs of its chains and the jobs added to it.
    #[must_use]
    pub const fn total_jobs(&self) -> u64 {
        self.total_jobs
    }

    /// How many of its jobs haven't succeeded or been skipped. A job that failed counts until a
    /// retry succeeds.
    #[must_use]
    pub const fn pending_jobs(&self) -> u64 {
        self.pending_jobs
    }

    /// How many of its jobs have failed for good, and not succeeded since on a retry.
    #[must_use]
    pub const fn failed_jobs(&self) -> u64 {
        self.failed_jobs
    }

    /// How many of its jobs have succeeded or been skipped.
    #[must_use]
    pub const fn processed_jobs(&self) -> u64 {
        self.processed_jobs
    }

    /// The share of its jobs that have been processed, from 0 to 100.
    #[must_use]
    pub const fn progress(&self) -> u8 {
        self.progress
    }

    /// When the batch was dispatched.
    #[must_use]
    pub const fn created_at(&self) -> Timestamp {
        self.created_at
    }

    /// When the batch was cancelled, if it was.
    #[must_use]
    pub const fn cancelled_at(&self) -> Option<Timestamp> {
        self.cancelled_at
    }

    /// When every job of the batch had run, if they have.
    #[must_use]
    pub const fn finished_at(&self) -> Option<Timestamp> {
        self.finished_at
    }

    /// Whether every job of the batch has run: each has succeeded, failed or been skipped.
    #[must_use]
    pub const fn is_finished(&self) -> bool {
        self.finished_at.is_some()
    }

    /// Whether the batch has been cancelled.
    #[must_use]
    pub const fn is_cancelled(&self) -> bool {
        self.cancelled_at.is_some()
    }

    /// Whether any of its jobs has failed for good.
    #[must_use]
    pub const fn has_failures(&self) -> bool {
        self.failed_jobs > 0
    }
}

/// The jobs of a batch: a job or chain, a tuple of jobs and chains of any types, or a `Vec` or
/// array of jobs or chains of one type.
///
/// [`queue::batch`](super::batch) and [`Attempt::add_to_batch`](super::Attempt::add_to_batch) take it.
pub trait IntoBatchJobs: Sealed {
    /// The jobs, each as a chain.
    #[doc(hidden)]
    fn into_chains(self) -> Result<Vec<Chain>>;
}

/// One job of a batch: a job, or a chain of jobs.
pub trait IntoBatchJob: Sealed {
    /// The job as a chain.
    #[doc(hidden)]
    fn into_chain(self) -> Result<Chain>;
}

mod private {
    pub trait Sealed {}
}

use private::Sealed;

impl<J: Job> Sealed for J {}

impl<J: Job> IntoBatchJob for J {
    fn into_chain(self) -> Result<Chain> {
        Ok(Chain {
            jobs: vec![Link::new(self)?],
            ..Chain::default()
        })
    }
}

impl Sealed for super::PendingChain {}

impl IntoBatchJob for super::PendingChain {
    fn into_chain(self) -> Result<Chain> {
        Self::into_chain(self)
    }
}

impl<J: Job> IntoBatchJobs for J {
    fn into_chains(self) -> Result<Vec<Chain>> {
        Ok(vec![IntoBatchJob::into_chain(self)?])
    }
}

impl IntoBatchJobs for super::PendingChain {
    fn into_chains(self) -> Result<Vec<Chain>> {
        Ok(vec![IntoBatchJob::into_chain(self)?])
    }
}

impl<J: IntoBatchJob> Sealed for Vec<J> {}

impl<J: IntoBatchJob> IntoBatchJobs for Vec<J> {
    fn into_chains(self) -> Result<Vec<Chain>> {
        self.into_iter().map(IntoBatchJob::into_chain).collect()
    }
}

impl<J: IntoBatchJob, const N: usize> Sealed for [J; N] {}

impl<J: IntoBatchJob, const N: usize> IntoBatchJobs for [J; N] {
    fn into_chains(self) -> Result<Vec<Chain>> {
        self.into_iter().map(IntoBatchJob::into_chain).collect()
    }
}

macro_rules! tuple_batch_jobs {
    ($($name:ident),+) => {
        impl<$($name: IntoBatchJob),+> Sealed for ($($name,)+) {}

        impl<$($name: IntoBatchJob),+> IntoBatchJobs for ($($name,)+) {
            #[expect(non_snake_case, reason = "the bindings reuse the type parameters' names")]
            fn into_chains(self) -> Result<Vec<Chain>> {
                let ($($name,)+) = self;
                Ok(vec![$($name.into_chain()?),+])
            }
        }
    };
}

tuple_batch_jobs!(A);
tuple_batch_jobs!(A, B);
tuple_batch_jobs!(A, B, C);
tuple_batch_jobs!(A, B, C, D);
tuple_batch_jobs!(A, B, C, D, E);
tuple_batch_jobs!(A, B, C, D, E, F);
tuple_batch_jobs!(A, B, C, D, E, F, G);
tuple_batch_jobs!(A, B, C, D, E, F, G, H);
tuple_batch_jobs!(A, B, C, D, E, F, G, H, I);
tuple_batch_jobs!(A, B, C, D, E, F, G, H, I, K);
tuple_batch_jobs!(A, B, C, D, E, F, G, H, I, K, L);
tuple_batch_jobs!(A, B, C, D, E, F, G, H, I, K, L, M);

/// A batch of jobs on its way to the queue. Await it to dispatch every job at once.
///
/// The jobs run side by side, on as many workers as take them. Once every job has run, the batch
/// dispatches its [`then`](Self::then) jobs if they all succeeded, and its [`finally`](Self::finally)
/// jobs whatever happened. The first job that fails for good dispatches its [`catch`](Self::catch)
/// jobs and cancels the batch, unless the batch [allows failures](Self::allow_failures). Inside a
/// database transaction, the batch waits for the transaction to commit, as a
/// [`dispatch`](super::dispatch) does.
///
/// ```no_run
/// # #[derive(serde::Serialize, serde::Deserialize)] pub struct ImportCsv { pub import_id: i64, pub chunk: u32 }
/// # #[laravel::queue::job] impl ImportCsv { async fn handle(self) {} }
/// # #[derive(serde::Serialize, serde::Deserialize)] pub struct ImportSucceeded { pub import_id: i64 }
/// # #[laravel::queue::job] impl ImportSucceeded { async fn handle(self) {} }
/// # #[derive(serde::Serialize, serde::Deserialize)] pub struct ImportFailed { pub import_id: i64 }
/// # #[laravel::queue::job] impl ImportFailed { async fn handle(self) {} }
/// use laravel::queue;
///
/// # async fn example(import_id: i64) -> laravel::Result<()> {
/// let batch_id = queue::batch([
///     ImportCsv { import_id, chunk: 1 },
///     ImportCsv { import_id, chunk: 2 },
///     ImportCsv { import_id, chunk: 3 },
/// ])
/// .name("Import CSV")
/// .then(ImportSucceeded { import_id })
/// .catch(ImportFailed { import_id })
/// .await?;
/// # Ok(()) }
/// ```
#[must_use = "a batch is dispatched only when it's awaited"]
pub struct PendingBatch {
    spec: BatchSpec,
    /// The first job that couldn't be encoded, returned when the batch is awaited.
    error: Option<Error>,
    caller: &'static Location<'static>,
}

impl PendingBatch {
    #[track_caller]
    pub(super) fn new(jobs: impl IntoBatchJobs) -> Self {
        let caller = Location::caller();
        let (id, jobs) = match BatchId::generate().and_then(|id| Ok((id, jobs.into_chains()?))) {
            Ok(created) => created,
            Err(error) => {
                return Self {
                    spec: BatchSpec {
                        id: BatchId(uuid::Uuid::nil()),
                        name: None,
                        jobs: Vec::new(),
                        options: Options::default(),
                    },
                    error: Some(error),
                    caller,
                };
            }
        };

        Self {
            spec: BatchSpec {
                id,
                name: None,
                jobs,
                options: Options::default(),
            },
            error: None,
            caller,
        }
    }

    /// Name the batch, as [`Batch::name`] reports it.
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.spec.name = Some(name.into());
        self
    }

    /// Dispatch `jobs` once every job of the batch has succeeded. A cancelled batch never
    /// dispatches them.
    pub fn then(mut self, jobs: impl IntoJobs) -> Self {
        let links = self.encode(jobs);
        self.spec.options.then.extend(links);
        self
    }

    /// Dispatch `jobs` when the first of the batch's jobs fails for good.
    pub fn catch(mut self, jobs: impl IntoJobs) -> Self {
        let links = self.encode(jobs);
        self.spec.options.catch.extend(links);
        self
    }

    /// Dispatch `jobs` once every job of the batch has run, whether it succeeded, failed or was
    /// skipped because the batch was cancelled.
    pub fn finally(mut self, jobs: impl IntoJobs) -> Self {
        let links = self.encode(jobs);
        self.spec.options.finally.extend(links);
        self
    }

    /// Keep the batch running when one of its jobs fails for good, rather than cancelling it.
    pub fn allow_failures(mut self) -> Self {
        self.spec.options.allow_failures = true;
        self
    }

    /// Push every job of the batch, and the jobs it dispatches, to this connection rather than
    /// the default one.
    pub fn on_connection(mut self, connection: impl Into<String>) -> Self {
        self.spec.options.connection = Some(connection.into());
        self
    }

    /// Push every job of the batch, and the jobs it dispatches, to this queue, rather than the
    /// one each job's options or connection choose.
    pub fn on_queue(mut self, queue: impl Into<String>) -> Self {
        self.spec.options.queue = Some(queue.into());
        self
    }

    fn encode(&mut self, jobs: impl IntoJobs) -> Vec<Link> {
        jobs.into_links().unwrap_or_else(|error| {
            self.error.get_or_insert(error);
            Vec::new()
        })
    }

    fn into_spec(self) -> Result<BatchSpec> {
        match self.error {
            Some(error) => Err(error),
            None => Ok(self.spec),
        }
    }

    async fn send(self) -> Result<BatchId> {
        let context = Context::expect_for("laravel::queue::batch()", self.caller);
        let spec = self.into_spec()?;
        let id = spec.id;
        let dispatch = move || spec.dispatch(context, None);

        #[cfg(feature = "database")]
        crate::db::after_commit(move || async move { dispatch().await.map(drop) }).await?;
        #[cfg(not(feature = "database"))]
        dispatch().await?;
        Ok(id)
    }
}

impl IntoFuture for PendingBatch {
    type Output = Result<BatchId>;
    type IntoFuture = BoxFuture<'static, Result<BatchId>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(self.send())
    }
}

impl super::chain::sealed::Sealed for PendingBatch {}

/// A batch is a step of a chain: the chain goes on once every job of the batch has run.
impl IntoJobs for PendingBatch {
    fn into_links(self) -> Result<Vec<Link>> {
        Ok(vec![Link::Batch {
            batch: Box::new(self.into_spec()?),
        }])
    }
}

/// Batches need a database. Without a database driver feature, opening the store fails.
#[cfg(not(feature = "database"))]
mod unsupported {
    use std::convert::Infallible;

    use super::{Batch, BatchId, BatchSpec, Created, Ended, Options, Reached};
    use crate::queue::QueueManager;

    use crate::{Error, Result};

    pub(crate) struct Store(Infallible);

    impl Store {
        pub(crate) fn open(_manager: &QueueManager) -> Result<Self> {
            Err(Error::msg(
                500,
                "Batches are kept in database tables, which need a database driver feature: \
                 [database-sqlite], [database-postgres] or [database-mysql]",
            ))
        }

        pub(crate) async fn create(&self, _batch: &BatchSpec) -> Result<Created> {
            match self.0 {}
        }

        pub(crate) async fn add(&self, _id: BatchId, _members: &[uuid::Uuid]) -> Result<Options> {
            match self.0 {}
        }

        pub(crate) async fn record(
            &self,
            _id: BatchId,
            _member: uuid::Uuid,
            _ended: Ended,
            _rest: &[uuid::Uuid],
            _joined: &[uuid::Uuid],
        ) -> Result<Option<Reached>> {
            match self.0 {}
        }

        pub(crate) async fn cancel(&self, _id: BatchId) -> Result<()> {
            match self.0 {}
        }

        pub(crate) async fn find(&self, _id: BatchId) -> Result<Option<Batch>> {
            match self.0 {}
        }
    }
}
