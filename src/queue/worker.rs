//! Running reserved jobs from a connection, and applying the retry rules to how they end.

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::task::JoinHandle;
use tokio::time::Instant;

#[cfg(feature = "database")]
use super::database::{self, FailedJob};
use super::events::{JobFailed, JobInfo, JobOutcome, JobProcessed};
use super::job::Registered;
use super::payload::{Outcome, Payload, Place, unix_now};
use super::{ErasedDriver, ErasedJob, Failed, HEARTBEAT, JobId, JobOptions, JobTimedOut, QueueManager};
use crate::context::Context;
use crate::{Error, Result};

/// How many times a job may fail when it doesn't set `tries`.
const DEFAULT_TRIES: u32 = 1;

/// How long one attempt may run when the job doesn't set `timeout`.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);

/// How many times a job without `retry_for` may run before a release fails it, so a job that
/// releases itself forever stops.
const RUN_LIMIT: u32 = 100;

/// One finished attempt, as the worker reports it.
#[derive(Debug)]
pub(crate) struct Processed {
    pub(crate) name: String,
    pub(crate) outcome: JobOutcome,
    pub(crate) duration: Duration,
}

/// A job a worker reserved, shared with its heartbeat.
pub(crate) type Reserved = Arc<dyn ErasedJob>;

/// Runs jobs from one connection.
pub(crate) struct Worker {
    connection: String,
    driver: Arc<dyn ErasedDriver>,
    #[cfg(feature = "database")]
    failed: Option<database::Failed>,
}

impl Worker {
    /// A worker for a connection, with the queue it works when none is named.
    pub(crate) async fn new(manager: &QueueManager, connection: &str) -> Result<(Self, String)> {
        let (driver, queue) = manager.worked(connection).await?;
        #[cfg_attr(
            not(feature = "database"),
            expect(unused_variables, reason = "failed jobs need a database")
        )]
        let failed = manager.failed()?;
        let worker = Self {
            connection: connection.to_owned(),
            driver,
            #[cfg(feature = "database")]
            failed,
        };

        Ok((worker, queue))
    }

    /// Reserve the next available job, trying the queues in order.
    pub(crate) async fn reserve(&self, queues: &[String]) -> Result<Option<Reserved>> {
        self.driver.reserve(queues).await
    }

    /// Run a reserved job, then delete, release or fail it according to how it ended.
    pub(crate) async fn process(&self, job: Reserved) -> Result<Processed> {
        let started = Instant::now();
        let payload = match Payload::decode(job.payload()) {
            Ok(payload) => payload,
            Err(error) => return self.unreadable(&job, error, started).await,
        };
        let options = Registered::find(&payload.job)
            .map(|registered| registered.options())
            .unwrap_or_default();
        let place = Place {
            connection: &self.connection,
            queue: job.queue(),
            number: job.attempts(),
        };
        let tries = options.tries.unwrap_or(DEFAULT_TRIES);
        let timeout = options.timeout.unwrap_or(DEFAULT_TIMEOUT);

        let outcome = if job.abandoned() && job.failures() >= tries {
            Outcome::Failed {
                error: abandoned(),
                retry: false,
            }
        } else {
            if job.abandoned() {
                payload
                    .in_context(place, async {
                        tracing::warn!(
                            "The worker running this job stopped before it finished, which counts as a failure"
                        );
                    })
                    .await;
            }

            self.with_heartbeat(&job, async {
                match tokio::time::timeout(timeout, payload.run(place)).await {
                    Ok(outcome) => outcome,
                    Err(_) => Outcome::Failed {
                        error: JobTimedOut::new(timeout).into(),
                        retry: true,
                    },
                }
            })
            .await
        };
        let outcome = self.settle(&job, &payload, place, &options, timeout, outcome).await?;
        let duration = started.elapsed();

        payload
            .in_context(place, async {
                tracing::info!(target: "laravel::queue", %outcome, duration_ms = duration.as_millis(), "Job processed");
                emit(JobProcessed {
                    job: info(&payload, place),
                    outcome,
                    duration,
                })
                .await;
            })
            .await;

        Ok(Processed {
            name: payload.job,
            outcome,
            duration,
        })
    }

    /// Run `future` while renewing the job's reservation, so no other worker takes it over.
    ///
    /// The renewals run on their own task, so a job that blocks its thread keeps its reservation.
    async fn with_heartbeat<F: Future>(&self, job: &Reserved, future: F) -> F::Output {
        let _heartbeat = AbortOnDrop(crate::task::spawn(heartbeat(Arc::clone(job))));

        future.await
    }

    /// Apply the retry rules to how an attempt ended.
    async fn settle(
        &self,
        job: &Reserved,
        payload: &Payload,
        place: Place<'_>,
        options: &JobOptions,
        timeout: Duration,
        outcome: Outcome,
    ) -> Result<JobOutcome> {
        let expired = options.retry_for.is_some_and(|window| {
            let window = i64::try_from(window.as_secs()).unwrap_or(i64::MAX);
            payload.dispatched_at.saturating_add(window) <= unix_now()
        });

        match outcome {
            Outcome::Succeeded => {
                self.finish(job.delete().await?);
                Ok(JobOutcome::Succeeded)
            }
            Outcome::Deleted => {
                self.finish(job.delete().await?);
                Ok(JobOutcome::Deleted)
            }
            Outcome::Released(_) if expired => {
                let error = Error::msg(
                    500,
                    format!(
                        "[{}] was still releasing itself after its [retry_for] passed",
                        payload.job
                    ),
                );
                self.fail(job, payload, place, timeout, error).await
            }
            Outcome::Released(_) if options.retry_for.is_none() && job.attempts() >= RUN_LIMIT => {
                let error = Error::msg(
                    500,
                    format!(
                        "[{}] has run {RUN_LIMIT} times without finishing: give it a [retry_for] to keep releasing it",
                        payload.job
                    ),
                );
                self.fail(job, payload, place, timeout, error).await
            }
            Outcome::Released(delay) => {
                self.finish(job.release(delay, job.failures()).await?);
                Ok(JobOutcome::Released)
            }
            Outcome::Failed { error, retry } => {
                let failures = job.failures().saturating_add(1);
                if !retry || failures >= options.tries.unwrap_or(DEFAULT_TRIES) || expired {
                    return self.fail(job, payload, place, timeout, error).await;
                }

                payload.report(place, error).await;
                self.finish(job.release(backoff(&options.backoff, failures), failures).await?);
                Ok(JobOutcome::Retrying)
            }
        }
    }

    /// Fail a job for good: remove it, keep it with the failed jobs unless its driver kept it, run
    /// its `failed` hook and report its error.
    async fn fail(
        &self,
        job: &Reserved,
        payload: &Payload,
        place: Place<'_>,
        timeout: Duration,
        error: Error,
    ) -> Result<JobOutcome> {
        match job.fail(&error).await? {
            Failed::Lost => {
                self.finish(false);
                return Ok(JobOutcome::Failed);
            }
            Failed::Removed => self.record(job, payload.id, &error).await,
            Failed::Kept => {}
        }
        if tokio::time::timeout(timeout, payload.run_failed_hook(place, &error))
            .await
            .is_err()
        {
            payload.report(place, JobTimedOut::new(timeout).into()).await;
        }
        payload
            .in_context(place, async {
                emit(JobFailed {
                    job: info(payload, place),
                    error: error.to_string(),
                })
                .await;
                Context::expect("a failed job").report(error);
            })
            .await;

        Ok(JobOutcome::Failed)
    }

    /// Fail a job whose payload can't be read, keeping it with the failed jobs as it was stored.
    async fn unreadable(&self, job: &Reserved, error: Error, started: Instant) -> Result<Processed> {
        let stored: Option<Value> = serde_json::from_str(job.payload()).ok();
        let field = |name: &str| {
            stored
                .as_ref()
                .and_then(|stored| stored.get(name)?.as_str().map(str::to_owned))
        };
        let name = field("job").unwrap_or_else(|| "an unreadable job".to_owned());

        let failed = job.fail(&error).await?;
        if failed == Failed::Removed {
            let id = match field("id").and_then(|id| id.parse().ok()) {
                Some(id) => id,
                None => JobId::generate()?,
            };
            self.record(job, id, &error).await;
        }
        if self.finish(failed != Failed::Lost) {
            Context::expect("a queue worker").report(error);
        }

        Ok(Processed {
            name,
            outcome: JobOutcome::Failed,
            duration: started.elapsed(),
        })
    }

    /// Keep a failed job so it can be retried, reporting a failure to keep it.
    #[cfg(feature = "database")]
    async fn record(&self, job: &Reserved, id: JobId, error: &Error) {
        let Some(failed) = &self.failed else {
            return;
        };
        let record = FailedJob {
            id,
            connection: self.connection.clone(),
            queue: job.queue().to_owned(),
            payload: job.payload().to_owned(),
            error: error.to_string(),
            failed_at: unix_now(),
        };

        if let Err(error) = failed.record(&record).await {
            Context::expect("a queue worker").report(error);
        }
    }

    /// Failed jobs need a database, so without one [`Worker::new`] only runs when they're discarded.
    #[cfg(not(feature = "database"))]
    #[expect(clippy::unused_async, reason = "the same signature as with a database")]
    async fn record(&self, _job: &Reserved, _id: JobId, _error: &Error) {}

    /// Note when the job was no longer this worker's to delete or release, returning whether it was.
    fn finish(&self, owned: bool) -> bool {
        if !owned {
            tracing::warn!(
                target: "laravel::queue",
                connection = %self.connection,
                "A job's reservation lapsed before it finished, and another worker took it over"
            );
        }

        owned
    }
}

/// Renew a reservation until another worker takes the job over.
async fn heartbeat(job: Reserved) {
    let mut interval = tokio::time::interval_at(Instant::now() + HEARTBEAT, HEARTBEAT);
    loop {
        interval.tick().await;
        match job.renew().await {
            Ok(true) => {}
            Ok(false) => {
                tracing::warn!(
                    target: "laravel::queue",
                    "Another worker took over this job after its reservation lapsed, so it may run twice"
                );
                return;
            }
            Err(error) => {
                tracing::warn!(target: "laravel::queue", %error, "The job's reservation couldn't be renewed")
            }
        }
    }
}

/// Stops a task once its owner is dropped.
struct AbortOnDrop<T>(JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// The error for a job that kept stopping its worker until it ran out of tries.
fn abandoned() -> Error {
    Error::msg(
        500,
        "The job's worker stopped while running it, and it has no tries left",
    )
}

/// The wait before a retry, after `failures` failed attempts: the delays in order, the last
/// one repeating, and none when there are none.
fn backoff(delays: &[Duration], failures: u32) -> Duration {
    let index = usize::try_from(failures.saturating_sub(1)).unwrap_or(usize::MAX);

    delays
        .get(index)
        .or_else(|| delays.last())
        .copied()
        .unwrap_or(Duration::ZERO)
}

fn info(payload: &Payload, place: Place<'_>) -> JobInfo {
    JobInfo {
        id: payload.id,
        name: payload.job.clone(),
        connection: place.connection.to_owned(),
        queue: place.queue.to_owned(),
        attempt: place.number,
    }
}

/// Dispatch a worker event, reporting a listener's failure.
async fn emit<E: Send + Sync + 'static>(event: E) {
    if let Err(error) = super::catch(crate::event::dispatch(event)).await {
        Context::expect("a queue event").report(error);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_follows_the_delays_and_repeats_the_last() {
        let delays = [Duration::from_secs(10), Duration::from_secs(60)];

        assert_eq!(backoff(&delays, 1), Duration::from_secs(10));
        assert_eq!(backoff(&delays, 2), Duration::from_secs(60));
        assert_eq!(backoff(&delays, 5), Duration::from_secs(60));
        assert_eq!(backoff(&[], 3), Duration::ZERO);
    }
}
