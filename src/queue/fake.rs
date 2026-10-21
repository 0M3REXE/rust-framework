use std::any::{TypeId, type_name};
use std::collections::HashSet;
use std::fmt;
use std::ops::Deref;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use super::payload::Payload;
use super::{Job, JobId, QueueManager};
use crate::context::Context;

/// Record this application's dispatched jobs without pushing or running them.
///
/// Keep the returned handle alive while exercising the application. Dropping it removes this fake;
/// an enclosing fake becomes active again. The newest fake controls dispatch, including when it
/// only selects certain jobs. HTTP requests, console commands and application scopes share the
/// same fake, and separate applications never share one.
///
/// Recorded jobs are decoded from their payloads for assertions, so a job that doesn't survive
/// serialization fails its test.
///
/// # Panics
///
/// Panics outside an application context.
///
/// ```
/// use laravel::{Application, queue};
///
/// #[derive(serde::Serialize, serde::Deserialize)]
/// struct ProcessPodcast { podcast_id: i64 }
///
/// #[queue::job]
/// impl ProcessPodcast {
///     async fn handle(self) {}
/// }
///
/// let app = Application::configure()
///     .replace_env(laravel::config::Env::default())
///     .create();
/// laravel::testing::__run(app.scope(async {
///     let queue = queue::fake();
///     ProcessPodcast { podcast_id: 42 }.dispatch().on_queue("podcasts").await.unwrap();
///     queue.assert_pushed::<ProcessPodcast>();
///     queue.assert_pushed_where::<ProcessPodcast>(|job| job.podcast_id == 42 && job.queue() == "podcasts");
/// }));
/// ```
#[track_caller]
pub fn fake() -> QueueFake {
    let manager = QueueManager::of(Context::expect("laravel::queue::fake()").services());
    let recording = Arc::new(Recording::default());

    manager
        .fakes
        .0
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(Arc::clone(&recording));

    QueueFake {
        fakes: Arc::clone(&manager.fakes),
        recording,
    }
}

/// An active queue fake and its typed assertions.
///
/// The handle is not cloneable: its lifetime determines when the fake is active.
#[must_use = "Keep the queue fake alive while exercising the application; dropping it restores dispatch."]
pub struct QueueFake {
    fakes: Arc<Fakes>,
    recording: Arc<Recording>,
}

impl QueueFake {
    /// Fake only selected jobs, letting others be pushed normally without recording them.
    ///
    /// The first call switches from all jobs to a selection; further calls add jobs. Configure
    /// the selection before dispatching jobs.
    #[must_use = "Keep the selected queue fake alive while exercising the application."]
    pub fn only<J: Job>(self) -> Self {
        self.recording
            .state()
            .only
            .get_or_insert_with(HashSet::new)
            .insert(TypeId::of::<J>());
        self
    }

    /// Fake every job except these, which are pushed normally without being recorded. Further
    /// calls add jobs. Configure the selection before dispatching jobs.
    #[must_use = "Keep the selected queue fake alive while exercising the application."]
    pub fn except<J: Job>(self) -> Self {
        self.recording.state().except.insert(TypeId::of::<J>());
        self
    }

    /// The recorded jobs of this type, in dispatch order, each decoded from its payload.
    ///
    /// # Panics
    ///
    /// Panics when a recorded job can't be decoded from its payload.
    pub fn pushed<J: Job>(&self) -> Vec<Pushed<J>> {
        let records: Vec<Record> = self
            .recording
            .state()
            .records
            .iter()
            .filter(|record| record.job == TypeId::of::<J>())
            .cloned()
            .collect();

        // Decode outside the lock, since deserialization may reenter the application...
        records
            .into_iter()
            .map(|record| Pushed {
                job: serde_json::from_value(record.payload.data).unwrap_or_else(|error| {
                    panic!(
                        "The job `{}` couldn't be decoded from its payload: {error}",
                        type_name::<J>()
                    )
                }),
                id: record.payload.id,
                connection: record.connection,
                queue: record.queue,
                delay: record.delay,
            })
            .collect()
    }

    /// Assert that at least one job of this type was dispatched.
    ///
    /// # Panics
    ///
    /// Panics when none was recorded, naming the expected and recorded jobs.
    #[track_caller]
    pub fn assert_pushed<J: Job>(&self) -> &Self {
        assert!(
            self.count::<J>() > 0,
            "Expected job `{}` to be pushed at least once. Recorded jobs: {:?}.",
            type_name::<J>(),
            self.recorded_names(),
        );
        self
    }

    /// Assert that at least one job of this type satisfies the predicate. It receives a [`Pushed`],
    /// which dereferences to the job and also tells its queue, connection and delay.
    ///
    /// # Panics
    ///
    /// Panics when no matching job was recorded, or if the predicate panics.
    #[track_caller]
    pub fn assert_pushed_where<J: Job>(&self, predicate: impl Fn(&Pushed<J>) -> bool) -> &Self {
        let jobs = self.pushed::<J>();
        assert!(
            jobs.iter().any(&predicate),
            "Expected job `{}` matching the predicate. Recorded {} job(s) of this type.",
            type_name::<J>(),
            jobs.len(),
        );
        self
    }

    /// Assert the exact number of dispatches of this job, including zero.
    ///
    /// # Panics
    ///
    /// Panics when the count differs.
    #[track_caller]
    pub fn assert_pushed_times<J: Job>(&self, expected: usize) -> &Self {
        let actual = self.count::<J>();
        assert_eq!(
            actual,
            expected,
            "Expected job `{}` to be pushed {expected} time(s), but recorded {actual}.",
            type_name::<J>(),
        );
        self
    }

    /// Assert that this job was not dispatched.
    ///
    /// # Panics
    ///
    /// Panics when one or more jobs of this type were recorded.
    #[track_caller]
    pub fn assert_not_pushed<J: Job>(&self) -> &Self {
        self.assert_pushed_times::<J>(0)
    }

    /// Assert that no job of this type satisfies the predicate, though others of its type may
    /// have been dispatched.
    ///
    /// # Panics
    ///
    /// Panics when a matching job was recorded, or if the predicate panics.
    #[track_caller]
    pub fn assert_not_pushed_where<J: Job>(&self, predicate: impl Fn(&Pushed<J>) -> bool) -> &Self {
        let jobs = self.pushed::<J>();
        let matching = jobs.iter().filter(|job| predicate(job)).count();
        assert!(
            matching == 0,
            "Unexpected job `{}` matching the predicate: {matching} of {} recorded job(s) of this type match.",
            type_name::<J>(),
            jobs.len(),
        );
        self
    }

    /// Assert that this fake recorded no jobs. For a selective fake, this only checks the
    /// selected jobs.
    ///
    /// # Panics
    ///
    /// Panics when any job was recorded, naming the recorded jobs.
    #[track_caller]
    pub fn assert_nothing_pushed(&self) -> &Self {
        let names = self.recorded_names();
        assert!(
            names.is_empty(),
            "Expected no jobs to be pushed. Recorded jobs: {names:?}."
        );
        self
    }

    fn count<J: 'static>(&self) -> usize {
        self.recording
            .state()
            .records
            .iter()
            .filter(|record| record.job == TypeId::of::<J>())
            .count()
    }

    fn recorded_names(&self) -> Vec<String> {
        self.recording
            .state()
            .records
            .iter()
            .map(|record| record.payload.job.clone())
            .collect()
    }
}

impl Drop for QueueFake {
    fn drop(&mut self) {
        self.fakes
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|recording| !Arc::ptr_eq(recording, &self.recording));
    }
}

impl fmt::Debug for QueueFake {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QueueFake")
            .field("recorded_jobs", &self.recorded_names())
            .finish_non_exhaustive()
    }
}

/// A job a [`QueueFake`] recorded, decoded from its payload. Dereferences to the job.
#[derive(Debug, Clone)]
pub struct Pushed<J> {
    job: J,
    id: JobId,
    connection: String,
    queue: String,
    delay: Duration,
}

impl<J> Pushed<J> {
    /// The job.
    pub const fn job(&self) -> &J {
        &self.job
    }

    /// The job's ID.
    pub const fn id(&self) -> JobId {
        self.id
    }

    /// The connection it was dispatched to, such as `database`.
    pub fn connection(&self) -> &str {
        &self.connection
    }

    /// The queue it was dispatched to, such as `default`.
    pub fn queue(&self) -> &str {
        &self.queue
    }

    /// How long it was delayed, from when it was pushed.
    pub const fn delay(&self) -> Duration {
        self.delay
    }
}

impl<J> Deref for Pushed<J> {
    type Target = J;

    fn deref(&self) -> &J {
        &self.job
    }
}

#[derive(Default)]
pub(super) struct Fakes(Mutex<Vec<Arc<Recording>>>);

impl Fakes {
    /// Record the job with the active fake, returning whether it did.
    pub(super) fn record(
        &self,
        job: TypeId,
        payload: &Payload,
        connection: &str,
        queue: &str,
        delay: Duration,
    ) -> bool {
        let Some(recording) = self.0.lock().unwrap_or_else(PoisonError::into_inner).last().cloned() else {
            return false;
        };
        let mut state = recording.state();
        if !state.selects(job) {
            return false;
        }

        state.records.push(Record {
            job,
            payload: payload.clone(),
            connection: connection.to_owned(),
            queue: queue.to_owned(),
            delay,
        });
        true
    }
}

#[derive(Default)]
struct Recording(Mutex<State>);

impl Recording {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Default)]
struct State {
    only: Option<HashSet<TypeId>>,
    except: HashSet<TypeId>,
    records: Vec<Record>,
}

impl State {
    /// Whether this fake records the job: every job, or only the selected ones, but never the
    /// excepted ones.
    fn selects(&self, job: TypeId) -> bool {
        !self.except.contains(&job) && self.only.as_ref().is_none_or(|jobs| jobs.contains(&job))
    }
}

#[derive(Clone)]
struct Record {
    job: TypeId,
    payload: Payload,
    connection: String,
    queue: String,
    delay: Duration,
}
