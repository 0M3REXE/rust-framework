//! A queued job as it's stored, and running one from its payload.

use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tracing::Instrument;

use super::attempt::Requested;
use super::batch::{self, BatchChanges, BatchId, Ended};
use super::chain::{Chain, EncodedJob};
use super::job::Registered;
use super::{Attempt, JobId};
use crate::context::{Context, Values};
use crate::{Error, Result};

/// The payload format this version of Laravel Omega writes and reads.
const VERSION: u32 = 1;

/// A job as the queue stores it: its name and data, with the context it was dispatched in, the
/// rest of its chain and its batch.
///
/// Options such as tries and backoff aren't stored: the worker reads them from the job's type
/// when it runs, so a deployment that changes them applies to jobs already queued. The chain and
/// batch are stored, since only the payload knows which jobs follow this one and what it belongs
/// to.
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
    /// The batch the job belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) batch: Option<BatchId>,
    /// The W3C Trace Context fields of the span that pushed the job, which its runs continue.
    #[cfg(feature = "opentelemetry")]
    #[serde(default, skip_serializing_if = "std::collections::HashMap::is_empty")]
    pub(crate) trace: std::collections::HashMap<String, String>,
}

/// How one run of a job ended, with the rest of its chain, including the jobs it added, and what
/// it asked of its batch.
#[derive(Debug)]
pub(crate) struct Ran {
    pub(crate) outcome: Outcome,
    pub(crate) chain: Chain,
    pub(crate) batch: BatchChanges,
    /// The context values the job's code left, which its chain and batch carry on with.
    pub(crate) context: Option<ContextValues>,
}

/// A context's logged and hidden values.
pub(crate) type ContextValues = (Map<String, Value>, Map<String, Value>);

impl Ran {
    /// A run that ended before the job's own code ran.
    fn ended(outcome: Outcome) -> Self {
        Self {
            outcome,
            chain: Chain::default(),
            batch: BatchChanges::default(),
            context: None,
        }
    }

    fn failed(error: Error) -> Self {
        Self::ended(Outcome::Failed { error, retry: false })
    }
}

/// Where and how many times a job is running: its connection, queue and attempt number.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Place<'a> {
    pub(crate) connection: &'a str,
    pub(crate) queue: &'a str,
    pub(crate) number: u32,
}

impl Payload {
    /// The payload for dispatching an encoded job with a context's `values`, with its ID, and no
    /// chain or batch. Its runs continue the current span's trace.
    pub(crate) fn new(job: EncodedJob, values: &Values) -> Self {
        Self {
            version: VERSION,
            id: job.id,
            job: job.job,
            data: job.data,
            context: values.logged.clone(),
            hidden_context: values.hidden().clone(),
            dispatched_at: unix_now(),
            group: None,
            deduplication_id: None,
            debounce_id: job.debounce_id,
            chain: Chain::default(),
            batch: None,
            #[cfg(feature = "opentelemetry")]
            trace: crate::foundation::opentelemetry::job_trace(&tracing::Span::current()),
        }
    }

    pub(crate) fn encode(&self) -> Result<String> {
        serde_json::to_string(self).map_err(|error| Error::msg(500, format!("A job couldn't be encoded: {error}")))
    }

    pub(crate) fn decode(payload: &str) -> Result<Self> {
        serde_json::from_str(payload)
            .map_err(|error| Error::msg(500, format!("A queued job couldn't be read: {error}")))
    }

    /// Run one attempt of the job, unless its batch has been cancelled, which skips it.
    pub(crate) async fn attempt(&self, place: Place<'_>) -> Ran {
        let cancelled = match self.batch {
            Some(id) => self.in_context(batch::is_cancelled(id)).await,
            None => Ok(false),
        };

        match cancelled {
            Ok(true) => Ran::ended(Outcome::Skipped),
            Ok(false) => self.run(place).await,
            Err(error) => Ran::ended(Outcome::Failed { error, retry: true }),
        }
    }

    /// Run one attempt of the job in a fresh context of the current application, with the values
    /// of the context it was dispatched in. Returns how it ended, the rest of its chain with the
    /// jobs it added, which is empty when the job couldn't run, and what it asked of its batch.
    pub(crate) async fn run(&self, place: Place<'_>) -> Ran {
        if self.version != VERSION {
            return Ran::failed(Error::msg(
                500,
                format!(
                    "The job [{}] was queued in payload format {}, which this application can't read",
                    self.job, self.version
                ),
            ));
        }

        self.in_context(async {
            let registered = match Registered::find(&self.job) {
                Ok(registered) => registered,
                Err(error) => return Ran::failed(error),
            };
            if super::debounce::superseded(self).await {
                return Ran::ended(Outcome::Debounced);
            }
            let attempt = Arc::new(Attempt::new(self, registered.name(), place));
            let result = match registered.run(self.data.clone(), Arc::clone(&attempt)) {
                Ok(handle) => super::catch(handle).await,
                Err(error) => return Ran::failed(error),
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
            let values = Context::expect("a queued job").values();
            Ran {
                outcome,
                chain,
                batch: attempt.take_batch_changes(),
                context: Some((values.logged.clone(), values.hidden().clone())),
            }
        })
        .await
    }

    /// After a run, apply what it asked of its batch and record how it ended there, then
    /// dispatch the next step of its chain if it succeeded or deleted itself. A failure is
    /// recorded once the job fails for good, and a skipped job's chain stops.
    ///
    /// A job is recorded before the next step of its chain is dispatched. The next step is
    /// already counted, so the batch can't finish early, and a job that runs again because the
    /// dispatch failed isn't counted twice. Both happen with the context values the job's code
    /// left, so the next job sees the values this one added.
    pub(crate) async fn finish(
        &self,
        outcome: &Outcome,
        chain: Chain,
        mut changes: BatchChanges,
        context: Option<&ContextValues>,
    ) -> Result<()> {
        let ended = match outcome {
            Outcome::Succeeded | Outcome::Deleted => Some(Ended::Succeeded),
            Outcome::Skipped | Outcome::Debounced => Some(Ended::Skipped),
            Outcome::Released(_) | Outcome::Failed { .. } => None,
        };
        if let Some(id) = self.batch {
            if ended == Some(Ended::Succeeded) {
                changes.chained = chain
                    .member_ids()
                    .filter(|member| !self.chain.member_ids().any(|own| own == *member))
                    .collect();
            }
            self.in_context_with(context, async {
                let context = Context::expect("a batched job");
                batch::settle(id, self.id, ended, None, &self.chain, changes, &context).await
            })
            .await?;
        }
        if ended != Some(Ended::Succeeded) {
            return Ok(());
        }

        self.in_context_with(context, async {
            let context = Context::expect("a chained job");
            chain.dispatch_next(&context, context.values(), self.batch).await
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
        let span = self.span(place);

        async {
            let Ran {
                outcome,
                chain,
                batch,
                context,
            } = self.attempt(place).await;
            let finished = self.finish(&outcome, chain, batch, context.as_ref()).await;

            match outcome {
                Outcome::Failed { error, .. } => {
                    tracing::Span::current().record("otel.status_code", "error");
                    if let Err(error) = finished {
                        self.report(error).await;
                    }
                    self.run_failed_hook(place, &error, context.as_ref()).await;
                    Err(error)
                }
                _ => finished,
            }
        }
        .instrument(span)
        .await
    }

    /// The span one attempt of the job runs in, from the batch check to its `failed` hook. It
    /// continues the trace of the span that pushed the job, if the payload names one.
    pub(crate) fn span(&self, place: Place<'_>) -> tracing::Span {
        let manager = Context::current().map(|context| super::QueueManager::of(context.services()));
        let span = tracing::info_span!(
            target: "laravel::queue",
            "job",
            id = %self.id,
            job = %self.job,
            connection = place.connection,
            queue = place.queue,
            attempt = place.number,
            otel.name = %self.job,
            otel.kind = "consumer",
            otel.status_code = tracing::field::Empty,
            messaging.system = manager.as_ref().and_then(|manager| manager.messaging_system(place.connection)),
            messaging.operation.type = "process",
            messaging.destination.name = place.queue,
            messaging.message.id = %self.id,
        );
        #[cfg(feature = "opentelemetry")]
        crate::foundation::opentelemetry::continue_from(&span, &self.trace);

        span
    }

    /// Once the job has failed for good, record the failure in its batch, call its chain's
    /// `catch` callbacks, then run its `failed` hook on a fresh copy decoded from the payload,
    /// each with `values`, the context values the job's code left, when it ran. Their failures
    /// are reported. A job that can't be found or decoded doesn't run its hook.
    pub(crate) async fn run_failed_hook(&self, place: Place<'_>, error: &Error, values: Option<&ContextValues>) {
        self.in_context_with(values, async {
            let context = Context::expect("a failed job's chain");
            if let Some(id) = self.batch {
                let recorded = batch::settle(
                    id,
                    self.id,
                    Some(Ended::Failed),
                    Some(error),
                    &self.chain,
                    BatchChanges::default(),
                    &context,
                );
                if let Err(error) = recorded.await {
                    context.report(error);
                }
            }
            self.chain.call_catch(error, &context).await;
        })
        .await;
        let Ok(registered) = Registered::find(&self.job) else {
            return;
        };

        self.in_context_with(values, async {
            let attempt = Attempt::new(self, registered.name(), place);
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
    pub(crate) async fn report(&self, error: Error) {
        self.in_context(async { Context::expect("a failed job").report(error) })
            .await;
    }

    /// Run `future` in a fresh context with the dispatching context's values.
    pub(crate) async fn in_context<F: Future>(&self, future: F) -> F::Output {
        self.in_context_with(None, future).await
    }

    /// Run `future` in a fresh context with `values`, or else the dispatching context's.
    async fn in_context_with<F: Future>(&self, values: Option<&ContextValues>, future: F) -> F::Output {
        let context = Context::expect("a queued job").fresh();
        let (logged, hidden) = values.map_or_else(
            || (self.context.clone(), self.hidden_context.clone()),
            |(logged, hidden)| (logged.clone(), hidden.clone()),
        );
        context.restore_values(logged, hidden);

        context.scope(future).await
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
    /// Its batch was cancelled, so it didn't run.
    Skipped,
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
