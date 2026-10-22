use std::error::Error as StdError;
use std::future::{Future, IntoFuture};
use std::pin::Pin;

use jiff::ZonedArithmetic;

use crate::context::Context;
use crate::queue::{Job, JobList, Link, Outcome, Payload, Place};
use crate::{Application, Error};

/// Run one attempt of a job in-process and assert how it ended, without a queue or worker.
///
/// The job goes through its payload as a worker's would, so it must survive serialization, and
/// runs in a fresh context of the application. A failure doesn't run its `failed` hook, and a
/// success doesn't dispatch the jobs it added to its chain: [`TestJobResult::chain`] lists them.
///
/// ```
/// use laravel::queue::{Attempt, job};
/// use laravel::testing::RunsJobs;
/// use laravel::time::ToSpan;
///
/// #[derive(serde::Serialize, serde::Deserialize)]
/// struct ProcessPodcast { podcast_id: i64 }
///
/// #[job(tries = 3)]
/// impl ProcessPodcast {
///     async fn handle(self, attempt: &Attempt) {
///         if attempt.number() < 3 {
///             attempt.release(30.seconds());
///         }
///     }
/// }
///
/// let app = laravel::Application::configure()
///     .replace_env(laravel::config::Env::default())
///     .create();
/// laravel::testing::__run(async {
///     app.job(ProcessPodcast { podcast_id: 42 }).await.assert_released_after(30.seconds());
///     app.job(ProcessPodcast { podcast_id: 42 }).attempt(3).await.assert_succeeded();
/// });
/// ```
pub trait RunsJobs {
    /// Run one attempt of `job`, its first unless [`TestJob::attempt`] says otherwise.
    fn job<J: Job>(&self, job: J) -> TestJob<J>;
}

impl RunsJobs for Application {
    fn job<J: Job>(&self, job: J) -> TestJob<J> {
        TestJob {
            application: self.clone(),
            job,
            attempt: 1,
        }
    }
}

/// A pending attempt of a job. Await it to run the job.
#[derive(Debug)]
#[must_use = "a test job does nothing unless awaited"]
pub struct TestJob<J> {
    application: Application,
    job: J,
    attempt: u32,
}

impl<J: Job> TestJob<J> {
    /// Run as this attempt, starting at 1, as [`Attempt::number`](crate::queue::Attempt::number) reports.
    pub fn attempt(mut self, number: u32) -> Self {
        self.attempt = number.max(1);
        self
    }

    async fn run(self) -> TestJobResult {
        let Self {
            application,
            job,
            attempt,
        } = self;

        application
            .scope(async move {
                let context = Context::expect("laravel::testing::RunsJobs::job()");
                let connection = crate::queue::manager().default_connection().to_owned();
                let queue = J::options().queue.unwrap_or("default");
                let (outcome, chain) = match Link::new(job).and_then(|job| Payload::new(job, &context)) {
                    Ok(mut payload) => {
                        payload.debounce_id = None;
                        let place = Place {
                            connection: &connection,
                            queue,
                            number: attempt,
                        };
                        payload.run(place).await
                    }
                    Err(error) => (Outcome::Failed { error, retry: false }, Default::default()),
                };

                TestJobResult {
                    job: J::NAME,
                    outcome,
                    chain: JobList::new(chain.jobs),
                }
            })
            .await
    }
}

impl<J: Job> IntoFuture for TestJob<J> {
    type Output = TestJobResult;
    type IntoFuture = Pin<Box<dyn Future<Output = TestJobResult> + Send>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(self.run())
    }
}

/// How one attempt of a job ended.
#[derive(Debug)]
pub struct TestJobResult {
    job: &'static str,
    outcome: Outcome,
    chain: JobList,
}

impl TestJobResult {
    /// The jobs the attempt added to its chain with
    /// [`Attempt::prepend_to_chain`](crate::queue::Attempt::prepend_to_chain) and
    /// [`append_to_chain`](crate::queue::Attempt::append_to_chain), in the order they'd run.
    #[must_use]
    pub const fn chain(&self) -> &JobList {
        &self.chain
    }

    /// The error the job returned, or failed with, if it failed.
    #[must_use]
    pub const fn error(&self) -> Option<&Error> {
        match &self.outcome {
            Outcome::Failed { error, .. } => Some(error),
            Outcome::Succeeded | Outcome::Released(_) | Outcome::Deleted | Outcome::Debounced => None,
        }
    }

    /// Assert that the job finished without failing, releasing or deleting itself.
    ///
    /// # Panics
    ///
    /// Panics when it ended any other way.
    #[track_caller]
    pub fn assert_succeeded(&self) -> &Self {
        assert!(
            matches!(self.outcome, Outcome::Succeeded),
            "Expected job `{}` to succeed, but it {}.",
            self.job,
            self.ended(),
        );
        self
    }

    /// Assert that the job released itself back to its queue, after any delay.
    ///
    /// # Panics
    ///
    /// Panics when it ended any other way.
    #[track_caller]
    pub fn assert_released(&self) -> &Self {
        assert!(
            matches!(self.outcome, Outcome::Released(_)),
            "Expected job `{}` to be released, but it {}.",
            self.job,
            self.ended(),
        );
        self
    }

    /// Assert that the job released itself back to its queue with this delay.
    ///
    /// # Panics
    ///
    /// Panics when it ended any other way, or with another delay.
    #[track_caller]
    pub fn assert_released_after(&self, delay: impl Into<ZonedArithmetic>) -> &Self {
        let expected = crate::clock::exact_duration(delay);
        assert!(
            matches!(self.outcome, Outcome::Released(delay) if delay == expected),
            "Expected job `{}` to be released for {expected:?}, but it {}.",
            self.job,
            self.ended(),
        );
        self
    }

    /// Assert that the job deleted itself.
    ///
    /// # Panics
    ///
    /// Panics when it ended any other way.
    #[track_caller]
    pub fn assert_deleted(&self) -> &Self {
        assert!(
            matches!(self.outcome, Outcome::Deleted),
            "Expected job `{}` to be deleted, but it {}.",
            self.job,
            self.ended(),
        );
        self
    }

    /// Assert that the job failed: it returned an error, panicked, or failed itself.
    ///
    /// # Panics
    ///
    /// Panics when it ended any other way.
    #[track_caller]
    pub fn assert_failed(&self) -> &Self {
        assert!(
            self.error().is_some(),
            "Expected job `{}` to fail, but it {}.",
            self.job,
            self.ended(),
        );
        self
    }

    /// Assert that the job failed with an error of this type.
    ///
    /// # Panics
    ///
    /// Panics when it didn't fail, or failed with another error.
    #[track_caller]
    pub fn assert_failed_with<E: StdError + Send + Sync + 'static>(&self) -> &Self {
        assert!(
            self.error().is_some_and(Error::is::<E>),
            "Expected job `{}` to fail with `{}`, but it {}.",
            self.job,
            std::any::type_name::<E>(),
            self.ended(),
        );
        self
    }

    fn ended(&self) -> String {
        match &self.outcome {
            Outcome::Succeeded => "succeeded".to_owned(),
            Outcome::Released(delay) => format!("was released for {delay:?}"),
            Outcome::Deleted => "was deleted".to_owned(),
            Outcome::Debounced => "was debounced".to_owned(),
            Outcome::Failed { error, .. } => format!("failed: {error}"),
        }
    }
}
