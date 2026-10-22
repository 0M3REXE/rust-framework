//! A queued job as it's stored, and running one from its payload.

use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tracing::Instrument;

use super::attempt::Requested;
use super::chain::{Chain, Link};
use super::job::Registered;
use super::{Attempt, JobId};
use crate::context::Context;
use crate::{Error, Result};

/// The payload format this version of Laravel Omega writes and reads.
const VERSION: u32 = 1;

/// A job as the queue stores it: its name and data, with the context it was dispatched in and the
/// rest of its chain.
///
/// Options such as tries and backoff aren't stored: the worker reads them from the job's type
/// when it runs, so a deployment that changes them applies to jobs already queued. The chain is
/// stored, since only the payload knows which jobs follow this one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Payload {
    pub(crate) version: u32,
    pub(crate) id: JobId,
    pub(crate) job: String,
    pub(crate) data: Value,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub(crate) context: Map<String, Value>,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub(crate) hidden_context: Map<String, Value>,
    /// When the job was dispatched, as a Unix timestamp in seconds.
    pub(crate) dispatched_at: i64,
    /// The message group an SQS queue keeps the job in, and runs in order within.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) group: Option<String>,
    /// The ID an SQS FIFO queue drops later copies of the job by.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) deduplication_id: Option<String>,
    /// The job's debounce ID, when it's debounced. A job runs only while the cache names it as
    /// the latest dispatch with this ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) debounce_id: Option<String>,
    /// The jobs to dispatch once this one succeeds, and where they go.
    #[serde(default, skip_serializing_if = "Chain::is_empty")]
    pub(crate) chain: Chain,
}

/// Where and how many times a job is running: its connection, queue and attempt number.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Place<'a> {
    pub(crate) connection: &'a str,
    pub(crate) queue: &'a str,
    pub(crate) number: u32,
}

impl Payload {
    /// The payload for dispatching an encoded job from `context`, with a new ID and no chain.
    pub(crate) fn new(job: Link, context: &Context) -> Result<Self> {
        let values = context.values();

        Ok(Self {
            version: VERSION,
            id: JobId::generate()?,
            job: job.job,
            data: job.data,
            context: values.logged.clone(),
            hidden_context: values.hidden().clone(),
            dispatched_at: unix_now(),
            group: None,
            deduplication_id: None,
            debounce_id: job.debounce_id,
            chain: Chain::default(),
        })
    }

    /// The payload as it's stored.
    pub(crate) fn encode(&self) -> Result<String> {
        serde_json::to_string(self).map_err(|error| Error::msg(500, format!("A job couldn't be encoded: {error}")))
    }

    /// Read a stored payload.
    pub(crate) fn decode(payload: &str) -> Result<Self> {
        serde_json::from_str(payload)
            .map_err(|error| Error::msg(500, format!("A queued job couldn't be read: {error}")))
    }

    /// Run one attempt of the job in a fresh context of the current application, with the values
    /// of the context it was dispatched in. Returns how it ended, and the rest of its chain with
    /// the jobs it added, which is empty when the job couldn't run.
    pub(crate) async fn run(&self, place: Place<'_>) -> (Outcome, Chain) {
        if self.version != VERSION {
            let error = Error::msg(
                500,
                format!(
                    "The job [{}] was queued in payload format {}, which this application can't read",
                    self.job, self.version
                ),
            );
            return (Outcome::Failed { error, retry: false }, Chain::default());
        }

        self.in_context(place, async {
            let registered = match Registered::find(&self.job) {
                Ok(registered) => registered,
                Err(error) => return (Outcome::Failed { error, retry: false }, Chain::default()),
            };
            if super::debounce::superseded(self).await {
                return (Outcome::Debounced, Chain::default());
            }
            let attempt = Arc::new(Attempt::new(
                self.id,
                registered.name(),
                place.connection,
                place.queue,
                place.number,
                self.chain.jobs.clone(),
                self.debounce_id.clone(),
            ));
            let result = match registered.run(self.data.clone(), Arc::clone(&attempt)) {
                Ok(handle) => super::catch(handle).await,
                Err(error) => return (Outcome::Failed { error, retry: false }, Chain::default()),
            };
            let chain = Chain {
                jobs: attempt.take_chain(),
                ..self.chain.clone()
            };

            let outcome = match (attempt.take_request(), result) {
                (Some(Requested::Fail(error)), _) => Outcome::Failed { error, retry: false },
                (_, Err(error)) => Outcome::Failed { error, retry: true },
                (Some(Requested::Release(delay)), Ok(())) => Outcome::Released(delay),
                (Some(Requested::Delete), Ok(())) => Outcome::Deleted,
                (None, Ok(())) => Outcome::Succeeded,
            };
            (outcome, chain)
        })
        .await
    }

    /// Run the job once, as the `sync` connection does: a failure runs its `failed` hook and is
    /// returned, while a release or a later dispatch replacing it just ends it. A success or
    /// delete dispatches the next job of its chain, and returns that dispatch's error, such as
    /// the next job's own on `sync`.
    pub(crate) async fn run_once(&self, connection: &str, queue: &str) -> Result<()> {
        let place = Place {
            connection,
            queue,
            number: 1,
        };
        match self.run(place).await {
            (Outcome::Failed { error, .. }, _) => {
                self.run_failed_hook(place, &error).await;
                Err(error)
            }
            (Outcome::Succeeded | Outcome::Deleted, chain) => self.dispatch_next(place, chain).await,
            (Outcome::Released(_) | Outcome::Debounced, _) => Ok(()),
        }
    }

    /// Dispatch the next job of the chain, carrying the rest of the chain, from the job's context.
    pub(crate) async fn dispatch_next(&self, place: Place<'_>, mut chain: Chain) -> Result<()> {
        if chain.jobs.is_empty() {
            return Ok(());
        }
        let next = chain.jobs.remove(0);

        self.in_context(place, async {
            let context = Context::expect("a chained job");
            chain.dispatch(next, &context, None).await.map(drop)
        })
        .await
    }

    /// Once the job has failed for good, dispatch its chain's catch jobs, then run its `failed`
    /// hook on a fresh copy decoded from the payload. Their failures are reported. A job that
    /// can't be found or decoded doesn't run its hook.
    pub(crate) async fn run_failed_hook(&self, place: Place<'_>, error: &Error) {
        self.in_context(place, async {
            let context = Context::expect("a failed job's chain");
            for job in self.chain.catch.iter().cloned() {
                if let Err(error) = self.chain.dispatch_catch(job, &context).await {
                    context.report(error);
                }
            }
        })
        .await;
        let Ok(registered) = Registered::find(&self.job) else {
            return;
        };

        self.in_context(place, async {
            let attempt = Attempt::new(
                self.id,
                registered.name(),
                place.connection,
                place.queue,
                place.number,
                Vec::new(),
                None,
            );
            let failed = match registered.failed(self.data.clone(), error, &attempt) {
                Ok(failed) => super::catch(failed).await,
                Err(_) => Ok(()),
            };
            if let Err(error) = failed {
                Context::expect("a failed job's hook").report(error);
            }
        })
        .await;
    }

    /// Report an attempt's error through the exception handler, from the job's context.
    pub(crate) async fn report(&self, place: Place<'_>, error: Error) {
        self.in_context(place, async { Context::expect("a failed job").report(error) })
            .await;
    }

    /// Run `future` in a fresh context with the dispatching context's values, inside the job's span.
    pub(crate) async fn in_context<F: Future>(&self, place: Place<'_>, future: F) -> F::Output {
        let context = Context::expect("a queued job").fresh();
        context.restore_values(self.context.clone(), self.hidden_context.clone());
        let span = tracing::info_span!(
            target: "laravel::queue",
            "job",
            id = %self.id,
            job = %self.job,
            connection = place.connection,
            queue = place.queue,
            attempt = place.number,
        );

        context.scope(future.instrument(span)).await
    }
}

/// How one attempt of a job ended.
#[derive(Debug)]
pub(crate) enum Outcome {
    Succeeded,
    Released(Duration),
    Deleted,
    /// A later dispatch of the debounced job replaced it, so it didn't run.
    Debounced,
    /// The attempt failed. Without `retry`, the job asked to fail for good, or can't run at all.
    Failed {
        error: Error,
        retry: bool,
    },
}

/// The application's clock, as a Unix timestamp in seconds.
pub(crate) fn unix_now() -> i64 {
    let elapsed = crate::clock::system_now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();

    i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
}
