//! One run of a job, and what the job asks the queue to do once it returns.

use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use jiff::ZonedArithmetic;

use super::JobId;
use super::chain::{IntoJobs, Link};
use crate::Error;

/// One run of a job: which job, where it came from, and how many times it has run.
///
/// A job's `handle` may take `&Attempt` to ask the queue to release it for later, delete it, or
/// fail it without retrying. Each request takes effect once `handle` returns, and a later
/// request replaces an earlier one:
///
/// ```no_run
/// use laravel::container::Inject;
/// use laravel::queue::{Attempt, job};
/// use laravel::time::ToSpan;
/// # pub struct AudioProcessor;
/// # impl AudioProcessor { async fn is_busy(&self) -> bool { false } }
///
/// #[derive(serde::Serialize, serde::Deserialize)]
/// pub struct ProcessPodcast {
///     pub podcast_id: i64,
/// }
///
/// #[job]
/// impl ProcessPodcast {
///     async fn handle(self, audio: Inject<AudioProcessor>, attempt: &Attempt) {
///         if audio.is_busy().await {
///             attempt.release(30.seconds());
///         }
///     }
/// }
/// ```
#[derive(Debug)]
pub struct Attempt {
    id: JobId,
    name: &'static str,
    connection: String,
    queue: String,
    number: u32,
    requested: Mutex<Option<Requested>>,
    /// The jobs still to run in the job's chain, with any it added.
    chain: Mutex<Vec<Link>>,
    debounce_id: Option<String>,
}

/// What a job asked the queue to do once it returns.
#[derive(Debug)]
pub(crate) enum Requested {
    Release(Duration),
    Delete,
    Fail(Error),
}

impl Attempt {
    pub(crate) fn new(
        id: JobId,
        name: &'static str,
        connection: &str,
        queue: &str,
        number: u32,
        chain: Vec<Link>,
        debounce_id: Option<String>,
    ) -> Self {
        Self {
            id,
            name,
            connection: connection.to_owned(),
            queue: queue.to_owned(),
            number,
            requested: Mutex::new(None),
            chain: Mutex::new(chain),
            debounce_id,
        }
    }

    /// The job's ID, assigned when it was dispatched.
    #[must_use]
    pub const fn id(&self) -> JobId {
        self.id
    }

    /// The job's name, as `#[job]` registered it.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        self.name
    }

    /// The connection the job came from, such as `database`.
    #[must_use]
    pub fn connection(&self) -> &str {
        &self.connection
    }

    /// The queue the job came from, such as `default`.
    #[must_use]
    pub fn queue(&self) -> &str {
        &self.queue
    }

    /// Which run this is, starting at 1.
    #[must_use]
    pub const fn number(&self) -> u32 {
        self.number
    }

    /// The debounce ID the job was dispatched with, when it was debounced.
    pub(crate) fn debounce_id(&self) -> Option<&str> {
        self.debounce_id.as_deref()
    }

    /// Put the job back on its queue, to run again after `delay`. The next run is another attempt,
    /// so it counts toward the job's tries. The `sync` connection doesn't run jobs again.
    pub fn release(&self, delay: impl Into<ZonedArithmetic>) {
        self.request(Requested::Release(crate::clock::exact_duration(delay)));
    }

    /// Remove the job from its queue without running it again or failing it.
    pub fn delete(&self) {
        self.request(Requested::Delete);
    }

    /// Fail the job for good, without retrying it: its `failed` hook runs with `error`.
    pub fn fail(&self, error: impl Into<Error>) {
        self.request(Requested::Fail(error.into()));
    }

    /// Run `jobs` next, in order, before the rest of the chain: a job, a tuple of jobs, or a `Vec`
    /// or array of jobs of one type. A job that isn't in a chain starts one. The jobs join the
    /// chain only if this attempt succeeds or deletes the job.
    ///
    /// If a job can't be encoded, this calls [`fail`](Self::fail) with the encoding error.
    pub fn prepend_to_chain(&self, jobs: impl IntoJobs) {
        match jobs.into_links() {
            Ok(links) => {
                self.chain().splice(0..0, links);
            }
            Err(error) => self.fail(error),
        }
    }

    /// Run `jobs` at the end of the chain, in order, after every job already in it: a job, a tuple
    /// of jobs, or a `Vec` or array of jobs of one type. A job that isn't in a chain starts one.
    /// The jobs join the chain only if this attempt succeeds or deletes the job.
    ///
    /// If a job can't be encoded, this calls [`fail`](Self::fail) with the encoding error.
    pub fn append_to_chain(&self, jobs: impl IntoJobs) {
        match jobs.into_links() {
            Ok(links) => self.chain().extend(links),
            Err(error) => self.fail(error),
        }
    }

    fn chain(&self) -> std::sync::MutexGuard<'_, Vec<Link>> {
        self.chain.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The jobs still to run in the chain, taken once the job returns.
    pub(crate) fn take_chain(&self) -> Vec<Link> {
        std::mem::take(&mut *self.chain())
    }

    fn request(&self, requested: Requested) {
        let replaced = self
            .requested
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .replace(requested);
        drop(replaced);
    }

    /// What the job asked for, taken once it returns.
    pub(crate) fn take_request(&self) -> Option<Requested> {
        self.requested.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
}
