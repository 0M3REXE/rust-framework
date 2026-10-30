//! The job tail that email, text messages, and notification channel messages share when queued:
//! where the job goes, how often it retries, and which errors end it.

use std::future::Future;
use std::time::Duration;

use super::{Attempt, Job, JobOptions};
use crate::time::Moment;
use crate::{Error, Result};

/// Where a delivery job goes and how long it waits, as `on_connection`, `on_queue`, and `delay`
/// set them. A sender's own defaults, such as `MAIL_QUEUE`, fill in what they leave out.
#[derive(Debug, Default)]
pub(crate) struct Placement {
    pub(crate) connection: Option<String>,
    pub(crate) queue: Option<String>,
    pub(crate) delay: Option<Moment>,
}

impl Placement {
    /// The connection and queue: these, then the given defaults, then the queue's own defaults.
    pub(crate) fn resolve(
        &self,
        services: &crate::container::Services,
        connection: Option<&str>,
        queue: Option<&str>,
    ) -> Result<(String, String)> {
        super::QueueManager::of(services).route(
            self.connection.as_deref().or(connection),
            self.queue.as_deref().or(queue),
        )
    }
}

/// A delivery job's options: three tries, 10 seconds and then a minute apart.
pub(crate) fn options() -> JobOptions {
    JobOptions::new()
        .tries(3)
        .backoff([Duration::from_secs(10), Duration::from_secs(60)])
}

/// End a delivery attempt. An error that `rejected` says retrying can't change fails the job
/// for good, and any other error retries it.
pub(crate) fn settle<T>(attempt: &Attempt, delivered: Result<T>, rejected: fn(&Error) -> bool) -> Result<()> {
    match delivered {
        Ok(_) => Ok(()),
        Err(error) if rejected(&error) => {
            attempt.fail(error);
            Ok(())
        }
        Err(error) => Err(error),
    }
}

/// Push a delivery job to `connection` and `queue`, after `delay`.
pub(crate) async fn dispatch<J: Job>(job: J, connection: String, queue: String, delay: Option<Moment>) -> Result<()> {
    let mut dispatch = super::dispatch(job).on_connection(connection).on_queue(queue);
    if let Some(delay) = delay {
        dispatch = dispatch.delay(delay);
    }

    dispatch.await.map(drop)
}

/// Record a faked delivery when a real one would reach the queue: once the active transaction
/// commits.
pub(crate) async fn record<F, Fut>(record: F) -> Result<()>
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: Future<Output = Result<()>> + Send + 'static,
{
    #[cfg(feature = "database")]
    return crate::db::after_commit(record).await;
    #[cfg(not(feature = "database"))]
    return record().await;
}
