//! A queued job as it's stored, and running one from its payload.

use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tracing::Instrument;

use super::attempt::Requested;
use super::job::Registered;
use super::{Attempt, Job, JobId};
use crate::context::Context;
use crate::{Error, Result};

/// The payload format this version of Laravel Omega writes and reads.
const VERSION: u32 = 1;

/// A job as the queue stores it: its name and data, with the context it was dispatched in.
///
/// Options such as tries and backoff aren't stored: the worker reads them from the job's type
/// when it runs, so a deployment that changes them applies to jobs already queued.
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
}

/// Where and how many times a job is running: its connection, queue and attempt number.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Place<'a> {
    pub(crate) connection: &'a str,
    pub(crate) queue: &'a str,
    pub(crate) number: u32,
}

impl Payload {
    /// The payload for dispatching `job` from `context`, with a new ID.
    pub(crate) fn new<J: Job>(job: &J, context: &Context) -> Result<Self> {
        let data = serde_json::to_value(job)
            .map_err(|error| Error::msg(500, format!("The job [{}] couldn't be encoded: {error}", J::NAME)))?;
        let values = context.values();

        Ok(Self {
            version: VERSION,
            id: JobId::generate()?,
            job: J::NAME.to_owned(),
            data,
            context: values.logged.clone(),
            hidden_context: values.hidden().clone(),
            dispatched_at: unix_now(),
            group: None,
            deduplication_id: None,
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
    /// of the context it was dispatched in.
    pub(crate) async fn run(&self, place: Place<'_>) -> Outcome {
        if self.version != VERSION {
            let error = Error::msg(
                500,
                format!(
                    "The job [{}] was queued in payload format {}, which this application can't read",
                    self.job, self.version
                ),
            );
            return Outcome::Failed { error, retry: false };
        }

        self.in_context(place, async {
            let registered = match Registered::find(&self.job) {
                Ok(registered) => registered,
                Err(error) => return Outcome::Failed { error, retry: false },
            };
            let attempt = Arc::new(Attempt::new(
                self.id,
                registered.name(),
                place.connection,
                place.queue,
                place.number,
            ));
            let result = match registered.run(self.data.clone(), Arc::clone(&attempt)) {
                Ok(handle) => super::catch(handle).await,
                Err(error) => return Outcome::Failed { error, retry: false },
            };

            match (attempt.take_request(), result) {
                (Some(Requested::Fail(error)), _) => Outcome::Failed { error, retry: false },
                (_, Err(error)) => Outcome::Failed { error, retry: true },
                (Some(Requested::Release(delay)), Ok(())) => Outcome::Released(delay),
                (Some(Requested::Delete), Ok(())) => Outcome::Deleted,
                (None, Ok(())) => Outcome::Succeeded,
            }
        })
        .await
    }

    /// Run the job once, as the `sync` connection does: a failure runs its `failed` hook and is
    /// returned, while a release or delete just ends it.
    pub(crate) async fn run_once(&self, connection: &str, queue: &str) -> Result<()> {
        let place = Place {
            connection,
            queue,
            number: 1,
        };
        match self.run(place).await {
            Outcome::Failed { error, .. } => {
                self.run_failed_hook(place, &error).await;
                Err(error)
            }
            Outcome::Succeeded | Outcome::Released(_) | Outcome::Deleted => Ok(()),
        }
    }

    /// Run the job's `failed` hook, on a fresh copy decoded from the payload, once it has failed
    /// for good. The hook's own failure is reported. Jobs that can't be found or decoded are skipped.
    pub(crate) async fn run_failed_hook(&self, place: Place<'_>, error: &Error) {
        let Ok(registered) = Registered::find(&self.job) else {
            return;
        };

        self.in_context(place, async {
            let attempt = Attempt::new(self.id, registered.name(), place.connection, place.queue, place.number);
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
