use std::any::type_name;
use std::collections::HashSet;
use std::fmt;
use std::ops::Deref;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use super::chain::Link;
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
            .insert(J::NAME);
        self
    }

    /// Fake every job except these, which are pushed normally without being recorded. Further
    /// calls add jobs. Configure the selection before dispatching jobs.
    #[must_use = "Keep the selected queue fake alive while exercising the application."]
    pub fn except<J: Job>(self) -> Self {
        self.recording.state().except.insert(J::NAME);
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
            .filter(|record| record.payload.job == J::NAME)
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
                chain: JobList(record.payload.chain.jobs),
                catch: JobList(record.payload.chain.catch),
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

    /// Assert that a chain of these job types was dispatched: a job of the first type, with the
    /// others as the rest of its chain, in order, as `assert_chained::<(ShipOrder, RecordShipment)>()`.
    ///
    /// To check the jobs' data, read [`Pushed::chain`] in [`assert_pushed_where`](Self::assert_pushed_where).
    ///
    /// # Panics
    ///
    /// Panics when no job of the first type was recorded with that chain, naming the recorded chains.
    #[track_caller]
    pub fn assert_chained<C: JobTypes>(&self) -> &Self {
        let expected = C::names();
        let (first, rest) = expected.split_first().expect("a tuple of job types has at least one");
        let chains = self.chains(first);
        assert!(
            chains.iter().any(|chain| chain == rest),
            "Expected job `{first}` to be pushed with the chain {rest:?}. Recorded chains of `{first}`: {chains:?}.",
        );
        self
    }

    /// Assert that a job of this type was dispatched without a chain.
    ///
    /// # Panics
    ///
    /// Panics when every recorded job of this type has a chain, or none was recorded.
    #[track_caller]
    pub fn assert_pushed_without_chain<J: Job>(&self) -> &Self {
        let chains = self.chains(J::NAME);
        assert!(
            chains.iter().any(Vec::is_empty),
            "Expected job `{}` to be pushed without a chain. Recorded chains of `{}`: {chains:?}.",
            type_name::<J>(),
            J::NAME,
        );
        self
    }

    /// The names of the chained jobs following each recorded job named `name`.
    fn chains(&self, name: &str) -> Vec<Vec<String>> {
        self.recording
            .state()
            .records
            .iter()
            .filter(|record| record.payload.job == name)
            .map(|record| record.payload.chain.jobs.iter().map(|link| link.job.clone()).collect())
            .collect()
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

    fn count<J: Job>(&self) -> usize {
        self.recording
            .state()
            .records
            .iter()
            .filter(|record| record.payload.job == J::NAME)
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
    chain: JobList,
    catch: JobList,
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

    /// The jobs chained after it, in the order they'll run.
    pub const fn chain(&self) -> &JobList {
        &self.chain
    }

    /// The jobs its chain dispatches if a job in the chain fails for good.
    pub const fn chain_catch(&self) -> &JobList {
        &self.catch
    }
}

/// Jobs waiting in a chain, as a test sees them: each job's name, and the job decoded on request.
#[derive(Debug, Clone, Default)]
pub struct JobList(Vec<Link>);

impl JobList {
    pub(crate) const fn new(jobs: Vec<Link>) -> Self {
        Self(jobs)
    }

    /// How many jobs there are.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether there are none.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Each job's name, in order, as `Job::NAME` gives it.
    #[must_use]
    pub fn names(&self) -> Vec<&str> {
        self.0.iter().map(|link| link.job.as_str()).collect()
    }

    /// The job at `index`, decoded, or `None` when there's no job there or it's another type.
    ///
    /// # Panics
    ///
    /// Panics when the job at `index` is of this type but can't be decoded.
    #[must_use]
    pub fn get<J: Job>(&self, index: usize) -> Option<J> {
        let link = self.0.get(index).filter(|link| link.job == J::NAME)?;

        Some(serde_json::from_value(link.data.clone()).unwrap_or_else(|error| {
            panic!(
                "The chained job `{}` couldn't be decoded from its payload: {error}",
                type_name::<J>()
            )
        }))
    }
}

/// A tuple of job types, such as `(ShipOrder, RecordShipment)`, naming a chain for
/// [`QueueFake::assert_chained`].
pub trait JobTypes {
    /// The jobs' names, in order.
    #[doc(hidden)]
    fn names() -> Vec<&'static str>;
}

macro_rules! job_types {
    ($($name:ident),+) => {
        impl<$($name: Job),+> JobTypes for ($($name,)+) {
            fn names() -> Vec<&'static str> {
                vec![$($name::NAME),+]
            }
        }
    };
}

job_types!(A);
job_types!(A, B);
job_types!(A, B, C);
job_types!(A, B, C, D);
job_types!(A, B, C, D, E);
job_types!(A, B, C, D, E, F);
job_types!(A, B, C, D, E, F, G);
job_types!(A, B, C, D, E, F, G, H);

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
    pub(super) fn record(&self, payload: &Payload, connection: &str, queue: &str, delay: Duration) -> bool {
        let Some(recording) = self.0.lock().unwrap_or_else(PoisonError::into_inner).last().cloned() else {
            return false;
        };
        let mut state = recording.state();
        if !state.selects(&payload.job) {
            return false;
        }

        state.records.push(Record {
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
    only: Option<HashSet<&'static str>>,
    except: HashSet<&'static str>,
    records: Vec<Record>,
}

impl State {
    /// Whether this fake records the job: every job, or only the selected ones, but never the
    /// excepted ones.
    fn selects(&self, job: &str) -> bool {
        !self.except.contains(job) && self.only.as_ref().is_none_or(|jobs| jobs.contains(job))
    }
}

#[derive(Clone)]
struct Record {
    payload: Payload,
    connection: String,
    queue: String,
    delay: Duration,
}
