//! A queued job as it's stored, and running one from its payload.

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
}

impl Payload {
    /// The payload for dispatching `job` from `context`, with a new ID.
    pub(crate) fn new<J: Job>(job: &J, context: &Context) -> Result<Self> {
        let data = serde_json::to_value(job)
            .map_err(|error| Error::msg(500, format!("The job `{}` couldn't be encoded: {error}", J::NAME)))?;
        let values = context.values();
        let dispatched_at = crate::clock::system_now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();

        Ok(Self {
            version: VERSION,
            id: JobId::generate()?,
            job: J::NAME.to_owned(),
            data,
            context: values.logged.clone(),
            hidden_context: values.hidden().clone(),
            dispatched_at: i64::try_from(dispatched_at).unwrap_or(i64::MAX),
        })
    }

    /// The payload as it's stored.
    #[cfg(any(
        feature = "database-sqlite",
        feature = "database-postgres",
        feature = "database-mysql"
    ))]
    pub(crate) fn encode(&self) -> Result<String> {
        serde_json::to_string(self).map_err(|error| Error::msg(500, format!("A job couldn't be encoded: {error}")))
    }

    /// Run one attempt of the job in a fresh context of the current application, with the values
    /// of the context it was dispatched in. With `final_attempt`, a failure runs the job's `failed`
    /// hook, whose own error is reported.
    pub(crate) async fn run(&self, connection: &str, queue: &str, number: u32, final_attempt: bool) -> Outcome {
        if self.version != VERSION {
            return Outcome::Failed(Error::msg(
                500,
                format!(
                    "The job `{}` was queued in payload format {}, which this application can't read",
                    self.job, self.version
                ),
            ));
        }

        let context = Context::expect("a queued job").fresh();
        context.restore_values(self.context.clone(), self.hidden_context.clone());
        let span = tracing::info_span!(
            target: "laravel::queue",
            "job",
            id = %self.id,
            job = %self.job,
            connection,
            queue,
            attempt = number,
        );

        context
            .clone()
            .scope(
                async {
                    let registered = match Registered::find(&self.job) {
                        Ok(registered) => registered,
                        Err(error) => return Outcome::Failed(error),
                    };
                    let attempt = Attempt::new(self.id, registered.name(), connection, queue, number);
                    let result = match registered.run(self.data.clone(), &attempt) {
                        Ok(handle) => super::catch(handle).await,
                        Err(error) => return Outcome::Failed(error),
                    };

                    let outcome = match (attempt.take_request(), result) {
                        (Some(Requested::Fail(error)), _) | (_, Err(error)) => Outcome::Failed(error),
                        (Some(Requested::Release(delay)), Ok(())) => Outcome::Released(delay),
                        (Some(Requested::Delete), Ok(())) => Outcome::Deleted,
                        (None, Ok(())) => Outcome::Succeeded,
                    };
                    if final_attempt && let Outcome::Failed(error) = &outcome {
                        let failed = match registered.failed(self.data.clone(), error, &attempt) {
                            Ok(failed) => super::catch(failed).await,
                            Err(error) => Err(error),
                        };
                        if let Err(error) = failed {
                            context.report(error);
                        }
                    }

                    outcome
                }
                .instrument(span),
            )
            .await
    }
}

/// How one attempt of a job ended.
#[derive(Debug)]
pub(crate) enum Outcome {
    Succeeded,
    Released(Duration),
    Deleted,
    Failed(Error),
}
