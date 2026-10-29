use std::any::Any;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};

use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use tracing::Instrument;

use crate::context::Context;
use crate::{Error, Result};

type Callback = Box<dyn FnOnce() -> BoxFuture<'static, Result<()>> + Send>;

tokio::task_local! {
    static CURRENT: Option<Scope>;
    static COMMITS: Arc<Commits>;
}

/// Root commits begun while a future runs, so work that must follow them, such as releasing a cache
/// lock after its caller stops waiting, can wait for them. A commit runs in a task of its own, so it
/// can outlive the future that began it.
pub(crate) struct Commits {
    running: tokio::sync::watch::Sender<usize>,
    parent: Option<Arc<Commits>>,
}

impl Commits {
    /// Track the root commits that `future` begins, including in nested tracking.
    pub(crate) fn track<F: Future>(future: F) -> (Arc<Self>, impl Future<Output = F::Output>) {
        let commits = Arc::new(Self {
            running: tokio::sync::watch::Sender::new(0),
            parent: COMMITS.try_with(Arc::clone).ok(),
        });
        (Arc::clone(&commits), COMMITS.scope(commits, future))
    }

    /// Wait until every tracked commit and its after-commit work has finished.
    pub(crate) async fn finished(&self) {
        let _ = self.running.subscribe().wait_for(|running| *running == 0).await;
    }

    fn start(self: &Arc<Self>) -> Running {
        let mut commits = Some(self);
        while let Some(tracked) = commits {
            tracked.running.send_modify(|running| *running += 1);
            commits = tracked.parent.as_ref();
        }
        Running(Arc::clone(self))
    }
}

/// A root commit in progress, counted by every enclosing [`Commits`] until it drops.
pub(super) struct Running(Arc<Commits>);

impl Drop for Running {
    fn drop(&mut self) {
        let mut commits = Some(&self.0);
        while let Some(tracked) = commits {
            tracked.running.send_modify(|running| *running -= 1);
            commits = tracked.parent.as_ref();
        }
    }
}

/// Count a root commit beginning in the current task, for as long as the returned value lives.
pub(super) fn commit_started() -> Option<Running> {
    COMMITS.try_with(Commits::start).ok()
}

/// A transaction frame installed for a task, and the task that runs the transaction's closure.
/// Only that task's queries join the transaction. A context restored in a spawned task keeps the
/// original task, so its queries don't join.
#[derive(Clone)]
pub struct Scope {
    frame: Arc<Frame>,
    task: Option<tokio::task::Id>,
}

/// The innermost scoped frame, or the savepoint begun in it with `begin` when one is open. Each
/// frame has at most one pending child, the last one begun, because a savepoint commits before its
/// parent.
pub fn current() -> Option<Arc<Frame>> {
    captured().map(|scope| scope.frame)
}

/// The current frame with the task that runs its transaction, for a context to restore elsewhere.
pub fn captured() -> Option<Scope> {
    let Scope { mut frame, task } = CURRENT.try_with(Clone::clone).ok().flatten()?;
    while let Some(child) = frame.open_child() {
        frame = child;
    }
    Some(Scope { frame, task })
}

/// Run `future` in `frame`'s transaction context, as the task whose queries join it.
///
/// While the future is alive, code outside it no longer follows the frame from its parent, so a
/// sibling `join!` branch keeps its own level instead of running its queries in this one.
pub fn scope<F: Future>(frame: Option<Arc<Frame>>, future: F) -> impl Future<Output = F::Output> {
    let entered = frame.as_ref().map(|frame| Entered::new(Arc::clone(frame)));
    let scope = frame.map(|frame| Scope {
        frame,
        task: tokio::task::try_id(),
    });
    async move {
        let _entered = entered;
        CURRENT.scope(scope, future).await
    }
}

/// Counts a frame's live scopes for as long as it's held.
struct Entered(Arc<Frame>);

impl Entered {
    fn new(frame: Arc<Frame>) -> Self {
        frame.scopes.fetch_add(1, Ordering::AcqRel);
        Self(frame)
    }
}

impl Drop for Entered {
    fn drop(&mut self) {
        self.0.scopes.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Restore a captured transaction context, keeping the task that joins it.
pub fn restore<F: Future>(scope: Option<Scope>, future: F) -> impl Future<Output = F::Output> {
    CURRENT.scope(scope, future)
}

pub fn sync_restore<T>(scope: Option<Scope>, function: impl FnOnce() -> T) -> T {
    CURRENT.sync_scope(scope, function)
}

#[derive(Clone, Copy)]
enum Status {
    Pending,
    Released,
    Committed,
    Aborted,
}

struct State {
    status: Status,
    callbacks: Vec<Callback>,
    children: Vec<Arc<Frame>>,
}

pub struct Frame {
    connection: u64,
    /// The transaction's shared connection, which queries joining it use.
    handle: Box<dyn Any + Send + Sync>,
    parent: Option<Weak<Self>>,
    enclosing: Option<Weak<Self>>,
    state: Mutex<State>,
    /// Whether the transaction has begun on the database, so queries can run in it.
    opened: AtomicBool,
    /// Live closures running in this frame, with [`scope`].
    scopes: AtomicUsize,
}

impl Frame {
    fn new(connection: u64, handle: Box<dyn Any + Send + Sync>, parent: Option<Arc<Self>>) -> Result<Arc<Self>> {
        let enclosing = match parent {
            Some(_) => None,
            None => current().as_ref().map(Arc::downgrade),
        };
        let frame = Arc::new(Self {
            connection,
            handle,
            parent: parent.as_ref().map(Arc::downgrade),
            enclosing,
            state: Mutex::new(State {
                status: Status::Pending,
                callbacks: Vec::new(),
                children: Vec::new(),
            }),
            opened: AtomicBool::new(false),
            scopes: AtomicUsize::new(0),
        });
        if let Some(parent) = parent {
            let mut state = parent.state.lock().unwrap_or_else(PoisonError::into_inner);
            if !matches!(state.status, Status::Pending) {
                return Err(Error::msg(500, "can't begin work in a completed transaction context"));
            }
            state.children.push(Arc::clone(&frame));
        }
        Ok(frame)
    }

    pub(super) fn handle<T: 'static>(&self) -> Option<&T> {
        self.handle.downcast_ref()
    }

    fn is_pending(&self) -> bool {
        matches!(
            self.state.lock().unwrap_or_else(PoisonError::into_inner).status,
            Status::Pending
        )
    }

    /// Record that the transaction has begun on the database.
    pub(super) fn open(&self) {
        self.opened.store(true, Ordering::Release);
    }

    /// The savepoint that code in this frame's scope runs in: one begun with `begin` and used inline.
    /// A savepoint still beginning, or one whose closure runs in its own scope, belongs to other code,
    /// such as another `join!` branch.
    fn open_child(&self) -> Option<Arc<Self>> {
        let child = self
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .children
            .last()
            .cloned()?;
        let inline = child.opened.load(Ordering::Acquire) && child.scopes.load(Ordering::Acquire) == 0;
        (inline && child.is_pending()).then_some(child)
    }

    fn register(&self, callback: Callback) -> Result<Option<Callback>> {
        let status = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if matches!(state.status, Status::Pending) {
                state.callbacks.push(callback);
                return Ok(None);
            }
            state.status
        };
        match status {
            Status::Released => self
                .parent
                .as_ref()
                .and_then(Weak::upgrade)
                .ok_or_else(|| Error::msg(500, "transaction parent is no longer available"))?
                .register(callback),
            Status::Committed => Ok(Some(callback)),
            Status::Aborted => Err(Error::msg(
                500,
                "can't register after-commit work in a rolled-back transaction context",
            )),
            Status::Pending => unreachable!(),
        }
    }

    fn finish(&self, committed: bool) -> Vec<Callback> {
        let (commit, callbacks, children) = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if matches!(state.status, Status::Aborted | Status::Committed) {
                return Vec::new();
            }
            let commit = committed && (self.parent.is_none() || matches!(state.status, Status::Released));
            state.status = if commit { Status::Committed } else { Status::Aborted };
            (
                commit,
                std::mem::take(&mut state.callbacks),
                std::mem::take(&mut state.children),
            )
        };
        let mut ready = Vec::new();
        for child in children {
            ready.extend(child.finish(committed));
        }
        if commit {
            ready.extend(callbacks);
        }
        ready
    }
}

pub(super) struct Callbacks {
    pub(super) frame: Arc<Frame>,
    finished: bool,
}

impl Callbacks {
    pub(super) fn new(connection: u64, handle: Box<dyn Any + Send + Sync>, parent: Option<Arc<Frame>>) -> Result<Self> {
        Ok(Self {
            frame: Frame::new(connection, handle, parent)?,
            finished: false,
        })
    }

    pub(super) async fn commit(mut self) -> Result<()> {
        self.finished = true;
        if self.frame.parent.is_some() {
            let mut state = self.frame.state.lock().unwrap_or_else(PoisonError::into_inner);
            if !matches!(state.status, Status::Pending) {
                return Err(AfterCommitError {
                    source: Error::msg(500, "parent transaction completed before its child committed").into(),
                }
                .into());
            }
            state.status = Status::Released;
            return Ok(());
        }
        let callbacks = self.frame.finish(true);
        if callbacks.is_empty() {
            return Ok(());
        }
        run_committed(callbacks).await
    }
}

/// Run a committed transaction's callbacks in a task of their own, so a caller that stops waiting,
/// such as a handler whose client disconnected, can't skip work for data that's already committed.
/// Graceful shutdown waits for the task, even for a commit made while it waits for requests in
/// progress, and its deadline stops it. The future is boxed, so the
/// context's types stay out of every committing future's type.
fn run_committed(callbacks: Vec<Callback>) -> BoxFuture<'static, Result<()>> {
    let context = Context::current();
    let work = context.as_ref().and_then(Context::committed_work);
    let cut_off = context.as_ref().map(Context::cutting_off);
    let run = AssertUnwindSafe(async move {
        for callback in callbacks {
            callback().await?;
        }
        Ok::<_, Error>(())
    })
    .catch_unwind()
    .map(|result| result.unwrap_or_else(|panic| Err(crate::exceptions::panic::into_error(&*panic))));

    let task = tokio::spawn(
        async move {
            let _work = work;
            match cut_off {
                Some(cut_off) => tokio::select! {
                    biased;
                    () = cut_off => Err(Error::msg(500, "the application shut down before after-commit work finished")),
                    result = run => result,
                },
                None => run.await,
            }
        }
        .instrument(tracing::Span::current()),
    );
    Box::pin(async move {
        let result = task.await.unwrap_or_else(|error| Err(error.into()));
        result.map_err(|source| AfterCommitError { source: source.into() }.into())
    })
}

impl Drop for Callbacks {
    fn drop(&mut self) {
        if !self.finished {
            self.frame.finish(false);
        }
    }
}

/// Where the current task stands relative to a pending transaction on `connection`.
pub(super) enum Enclosing {
    Outside,
    /// The task runs the innermost pending transaction level on the connection.
    Joins(Arc<Frame>),
    /// The transaction is pending, but another task runs it, such as the task that spawned this one.
    OtherTask,
}

pub(super) fn enclosing(connection: u64) -> Enclosing {
    let Some(Scope { mut frame, task }) = captured() else {
        return Enclosing::Outside;
    };
    loop {
        if frame.connection == connection && frame.is_pending() {
            return if task == tokio::task::try_id() {
                Enclosing::Joins(frame)
            } else {
                Enclosing::OtherTask
            };
        }
        match frame
            .parent
            .as_ref()
            .or(frame.enclosing.as_ref())
            .and_then(Weak::upgrade)
        {
            Some(outer) => frame = outer,
            None => return Enclosing::Outside,
        }
    }
}

/// A confirmed commit whose deferred callback failed. Database work must not be retried.
///
/// ```no_run
/// # fn example(error: laravel::Error) {
/// if error.is::<laravel::db::AfterCommitError>() {
///     tracing::error!("Data committed; deferred work needs separate recovery");
/// }
/// # }
/// ```
#[derive(Debug, thiserror::Error)]
#[error("database transaction committed, but an after-commit callback failed")]
pub struct AfterCommitError {
    #[source]
    source: Box<dyn std::error::Error + Send + Sync>,
}

/// Register async work with the active transaction context, or execute immediately when none exists.
///
/// The active context is the innermost transaction whose closure or `scope` this task is running, or its
/// open savepoint, whatever its connection. A savepoint's callbacks wait for the outermost commit of its physical transaction. A
/// transaction begun on another connection inside that closure runs its callbacks at its own commit.
/// Rollback and failed attempts discard their callbacks.
/// After a confirmed commit, the callbacks run in a task of their own, so they finish even if the caller
/// stops waiting, and graceful shutdown waits for them. A callback error or panic stops the remaining callbacks.
///
/// ```no_run
/// # async fn example() -> laravel::Result<()> {
/// laravel::db::after_commit(|| async {
///     tracing::info!("The transaction committed");
///     Ok(())
/// }).await?;
/// # Ok(()) }
/// ```
///
/// # Errors
/// Returns immediate callback failures or rejects registration through an aborted inherited context.
pub async fn after_commit<F, Fut>(callback: F) -> Result<()>
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: Future<Output = Result<()>> + Send + 'static,
{
    register(current(), callback).await
}

pub(super) async fn register<F, Fut>(frame: Option<Arc<Frame>>, callback: F) -> Result<()>
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: Future<Output = Result<()>> + Send + 'static,
{
    if let Some(callback) = defer(frame, callback)? {
        callback().await?;
    }
    Ok(())
}

/// Run synchronous work when `frame` commits, or now if it already has.
pub fn defer_sync(frame: Arc<Frame>, work: impl FnOnce() -> Result<()> + Send + 'static) -> Result<()> {
    match defer(Some(frame), move || std::future::ready(work()))? {
        Some(callback) => callback()
            .now_or_never()
            .unwrap_or_else(|| unreachable!("synchronous work completes on its first poll")),
        None => Ok(()),
    }
}

fn defer<F, Fut>(frame: Option<Arc<Frame>>, callback: F) -> Result<Option<Callback>>
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: Future<Output = Result<()>> + Send + 'static,
{
    let context = Context::current().map(Context::without_database_transaction);
    let callback: Callback = Box::new(move || {
        Box::pin(async move {
            match context {
                Some(context) => context.scope(async move { callback().await }).await,
                None => callback().await,
            }
        })
    });
    match frame {
        Some(frame) => frame.register(callback),
        None => Ok(Some(callback)),
    }
}
