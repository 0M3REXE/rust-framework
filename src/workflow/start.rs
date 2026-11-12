use std::future::IntoFuture;
use std::panic::Location;

use futures_util::future::BoxFuture;

use super::advance::{self, encode_context};
use super::store::NewRun;
use super::{Fakes, Manager, RunId, Workflow};
use crate::Result;
use crate::context::Context;
use crate::queue::__queueable::ModelRows;
use crate::queue::QueueManager;
use crate::time::Moment;

/// A run on its way to its store. Await it to save the run and queue its first advance, after
/// choosing where its jobs go.
///
/// Awaiting returns the run's [`RunId`]. The run keeps its connection and queue for its whole
/// life. Inside a database transaction, the run is saved and queued when the transaction
/// commits, and not at all if it rolls back, as a [dispatch](crate::queue::PendingDispatch) is.
///
/// ```no_run
/// # #[derive(laravel::queue::Queueable)]
/// # pub struct OnboardUser { pub user_id: i64 }
/// # #[laravel::workflow::workflow]
/// # impl OnboardUser { async fn handle(self, run: &laravel::workflow::Run) -> laravel::Result<()> { Ok(()) } }
/// use laravel::time::ToSpan;
///
/// # async fn example() -> laravel::Result<()> {
/// let run_id = OnboardUser { user_id: 42 }
///     .start()
///     .on_connection("redis")
///     .on_queue("workflows")
///     .delay(1.hours())
///     .await?;
/// # Ok(()) }
/// ```
#[derive(Debug)]
#[must_use = "a run starts only when its start is awaited"]
pub struct PendingStart<W> {
    workflow: W,
    connection: Option<String>,
    queue: Option<String>,
    delay: Option<Moment>,
    caller: &'static Location<'static>,
}

impl<W: Workflow> PendingStart<W> {
    #[track_caller]
    pub(super) fn new(workflow: W) -> Self {
        Self {
            workflow,
            connection: None,
            queue: None,
            delay: None,
            caller: Location::caller(),
        }
    }

    /// Send the run's jobs to this connection rather than the default one.
    pub fn on_connection(mut self, connection: impl Into<String>) -> Self {
        self.connection = Some(connection.into());
        self
    }

    /// Send the run's jobs to this queue rather than the one the workflow or connection chooses.
    pub fn on_queue(mut self, queue: impl Into<String>) -> Self {
        self.queue = Some(queue.into());
        self
    }

    /// Start the run later, after a span such as `1.hours()`, or at a
    /// [`Timestamp`](crate::time::Timestamp).
    pub fn delay(mut self, delay: impl Into<Moment>) -> Self {
        self.delay = Some(delay.into());
        self
    }

    async fn send(self) -> Result<RunId> {
        let context = Context::expect_for("laravel::workflow start()", self.caller);
        let (connection, queue) = QueueManager::of(context.services())
            .route(self.connection.as_deref(), self.queue.as_deref().or(W::queue()))?;
        let mut rows = ModelRows::new();
        let input = crate::queue::store_queueable("workflow", W::NAME, &self.workflow, &mut rows)?;
        let id = RunId::generate();
        if Fakes::of(&context).record(W::NAME, &input, rows, &connection, &queue) {
            return Ok(id);
        }

        let created_at = advance::now();
        let wake_at = self
            .delay
            .and_then(|delay| jiff::Timestamp::try_from(delay.time()).ok())
            .map_or(created_at, |at| at.max(created_at));
        let run = NewRun {
            id,
            workflow: W::NAME.to_owned(),
            input: serde_json::to_string(&input)?,
            context: encode_context(&context)?,
            connection,
            queue,
            created_at,
            wake_at,
        };
        let store = Manager::of(context.services()).store()?;
        let start = move || async move {
            let (connection, queue) = (run.connection.clone(), run.queue.clone());
            store.create(run).await?;

            advance::schedule(id, &connection, &queue, Some(wake_at)).await
        };
        #[cfg(feature = "database")]
        crate::db::after_commit(start).await?;
        #[cfg(not(feature = "database"))]
        start().await?;

        Ok(id)
    }
}

impl<W: Workflow> IntoFuture for PendingStart<W> {
    type Output = Result<RunId>;
    type IntoFuture = BoxFuture<'static, Result<RunId>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(self.send())
    }
}
