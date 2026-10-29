use std::fmt;
use std::marker::PhantomData;
use std::ops::{Deref, DerefMut};
use std::panic::Location;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, PoisonError, Weak};

use sqlx::pool::PoolConnection;
use sqlx_core::transaction::TransactionManager;
use tokio::sync::{Mutex, OwnedMutexGuard};

use crate::{Error, Result};

use super::callbacks::{self, Callbacks, Frame};
use super::query::Source;
use super::routing::ActiveTransaction;
use super::{Backend, Connection, Query};

/// Whether the physical transaction's server state is uncertain, so it must be discarded.
#[derive(Default)]
pub(super) struct Invalidation {
    /// Set by an interrupted lifecycle command, a lost connection, or an error that aborts the transaction.
    uncertain: AtomicBool,
    /// Set while a statement runs, so a statement canceled before the database answers leaves it set.
    in_flight: AtomicBool,
    /// Where the statement in flight was built.
    in_flight_at: std::sync::Mutex<Option<&'static Location<'static>>>,
    /// The statement error that made the transaction uncertain, such as a lost connection.
    cause: std::sync::Mutex<Option<Error>>,
}

impl Invalidation {
    pub(super) fn is_set(&self) -> bool {
        self.uncertain.load(Ordering::Acquire) || self.in_flight.load(Ordering::Acquire)
    }

    fn set(&self) {
        self.uncertain.store(true, Ordering::Release);
    }

    fn clear(&self) {
        self.uncertain.store(false, Ordering::Release);
    }

    pub(super) fn record<DB: Backend>(&self, error: &Error) {
        if DB::invalidates_transaction(error) || super::is_lost_connection(error) {
            *self.cause.lock().unwrap_or_else(PoisonError::into_inner) = Some(error.clone());
            self.set();
        }
    }

    /// The error for using an uncertain transaction, naming what made it uncertain.
    fn error(&self) -> Error {
        if self.in_flight.load(Ordering::Acquire) {
            let at = *self.in_flight_at.lock().unwrap_or_else(PoisonError::into_inner);
            let at = at.map_or_else(String::new, |at| format!(" at {at}"));
            return Error::msg(
                500,
                format!(
                    "the query{at} was canceled before the database answered, such as by a timeout, so it may \
                     or may not have run; roll this transaction back and start again"
                ),
            )
            .without_location();
        }
        if let Some(cause) = &*self.cause.lock().unwrap_or_else(PoisonError::into_inner) {
            return Error::msg(
                500,
                format!(
                    "an earlier query left this transaction's state uncertain; roll it back and start again. \
                     The query {}",
                    describe(cause)
                ),
            )
            .without_location();
        }
        Error::msg(
            500,
            "a command that begins, commits or rolls back a transaction was interrupted, such as by a timeout, \
             so this transaction's state is uncertain; roll it back and start again",
        )
        .without_location()
    }
}

/// An earlier statement error with where it ran, for an error about its consequences.
fn describe(error: &Error) -> String {
    let message = error.chain().map(ToString::to_string).collect::<Vec<_>>().join(": ");
    match error.location() {
        Some(location) => format!("at {location} failed: {message}"),
        None => format!("failed: {message}"),
    }
}

pub(super) trait ManagedTransaction: Sized {
    fn frame(&self) -> Arc<Frame>;
    fn commit(self) -> impl Future<Output = Result<()>>;
    fn rollback_after_error(self, error: &Error) -> impl Future<Output = Result<()>>;
}

pub(super) async fn run_once<T, Tx, F>(begin: impl Future<Output = Result<Tx>>, callback: F) -> Result<T>
where
    Tx: ManagedTransaction,
    F: AsyncFnOnce(&mut Tx) -> Result<T>,
{
    let mut transaction = begin.await?;
    match callbacks::scope(Some(transaction.frame()), callback(&mut transaction)).await {
        Ok(value) => transaction.commit().await.map(|()| value),
        Err(error) => {
            transaction.rollback_after_error(&error).await?;
            Err(error)
        }
    }
}

pub(super) async fn run<T, Tx, F, BeginFuture>(
    attempts: u32,
    mut begin: impl FnMut() -> BeginFuture,
    callback: F,
    retryable: impl Fn(&Error) -> bool,
) -> Result<T>
where
    Tx: ManagedTransaction,
    BeginFuture: Future<Output = Result<Tx>>,
    F: AsyncFnOnce(&mut Tx) -> Result<T> + Clone,
{
    if attempts == 0 {
        return Err(Error::msg(500, "transaction attempts must be positive"));
    }
    for attempt in 1..=attempts {
        match run_once(begin(), callback.clone()).await {
            Err(error) if attempt < attempts && retryable(&error) => {}
            result => return result,
        }
    }
    unreachable!("positive attempt count returns on its final attempt")
}

/// A writer transaction, or a savepoint inside one. Unfinished transactions roll back on drop.
///
/// The transaction's connection is shared. Queries without `tx` on the same connection join the
/// transaction while this task runs its closure or [`scope`](Self::scope), and they take turns with
/// queries through `tx`. Use the transaction and savepoint methods for lifecycle control, not raw SQL
/// transaction-control statements.
///
/// ```no_run
/// # #[cfg(feature = "database-sqlite")]
/// # async fn example(connection: laravel::db::Connection<laravel::db::sqlx::Sqlite>) -> laravel::Result<()> {
/// let mut transaction = connection.begin().await?;
/// transaction.query("INSERT INTO notes (body) VALUES (?)")
///     .bind("Keep this note").insert().await?;
/// let mut savepoint = transaction.begin().await?;
/// savepoint.query("INSERT INTO notes (body) VALUES (?)")
///     .bind("Discard this note").insert().await?;
/// savepoint.rollback().await?;
/// transaction.commit().await?;
/// # Ok(()) }
/// ```
pub struct Transaction<'c, DB: Backend> {
    connection: Connection<DB>,
    level: Level<DB>,
    active: ActiveTransaction,
    callbacks: Callbacks,
    parent: PhantomData<&'c mut ()>,
}

impl<DB: Backend> fmt::Debug for Transaction<'_, DB> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Transaction")
            .field("connection", &self.connection)
            .field("level", &self.level.pinned.depth)
            .finish_non_exhaustive()
    }
}

impl<'c, DB: Backend> Transaction<'c, DB> {
    /// Begin a level inside `outer`: a root transaction inside a newly shared connection's depth zero,
    /// or a savepoint inside an open level, whose frame is `parent`.
    pub(super) async fn new(connection: Connection<DB>, outer: Pinned<DB>, parent: Option<Arc<Frame>>) -> Result<Self> {
        let shared = Arc::clone(&outer.shared);
        let pinned = Pinned {
            shared: Arc::clone(&shared),
            failed: Arc::default(),
            depth: outer.depth + 1,
        };
        let handle = Handle {
            shared: Arc::downgrade(&shared),
            failed: Arc::clone(&pinned.failed),
            depth: pinned.depth,
        };
        let callbacks = Callbacks::new(connection.entry.id, Box::new(handle), parent)?;

        erased(async {
            // Locking the outer level fails while another branch of a `join!` holds a savepoint open.
            let mut physical = outer.lock().await?;
            // An interrupted begin leaves server state uncertain, including the parent of a savepoint...
            shared.invalidated.set();
            let result = DB::TransactionManager::begin(&mut physical, None)
                .await
                .map_err(Error::from);
            if result.as_ref().is_ok() || result.as_ref().is_err_and(rejected_by_database) {
                shared.invalidated.clear();
            }
            if result.is_ok() {
                physical.depth = outer.depth + 1;
            }
            result
        })
        .await?;
        callbacks.frame.open();

        let active = ActiveTransaction::new(connection.entry.routing());
        Ok(Self {
            connection,
            level: Level { pinned, open: true },
            active,
            callbacks,
            parent: PhantomData,
        })
    }

    /// Prepare SQL on this transaction's connection, never on another pooled connection.
    #[track_caller]
    pub fn query(&mut self, sql: impl sqlx::SqlSafeStr) -> Query<'_, DB> {
        Query::new(
            Source::Transaction {
                pinned: self.level.pinned.clone(),
                entry: self.connection.entry.clone(),
                joined: false,
                parent: PhantomData,
            },
            sql,
        )
    }

    /// Current physical nesting level. A root is level one, and savepoints are level two or more.
    pub fn level(&self) -> usize {
        self.level.pinned.depth
    }

    /// Create a nested savepoint on this writer. Its commit releases the savepoint, not the outer transaction.
    /// Canceling the savepoint's creation invalidates the parent transaction. Discard the parent instead of continuing.
    ///
    /// # Errors
    /// Fails when the database cannot establish the savepoint.
    pub async fn begin(&mut self) -> Result<Transaction<'_, DB>> {
        self.connection.entry.before_transaction(self.level())?;
        Transaction::new(
            self.connection.clone(),
            self.level.pinned.clone(),
            Some(Arc::clone(&self.callbacks.frame)),
        )
        .await
    }

    /// Lock the transaction's native `SQLx` connection, for features Laravel Omega doesn't wrap.
    /// Native queries bypass modification bookkeeping and query listeners. A query that joins the
    /// transaction while the guard is alive fails instead of waiting for it, so drop the guard first.
    ///
    /// ```no_run
    /// # #[cfg(feature = "database-sqlite")]
    /// # async fn example(connection: laravel::db::Connection<laravel::db::sqlx::Sqlite>) -> laravel::Result<()> {
    /// let mut tx = connection.begin().await?;
    /// laravel::db::sqlx::query("INSERT INTO notes (body) VALUES ('native')")
    ///     .execute(&mut *tx.native().await?)
    ///     .await?;
    /// tx.commit().await?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    /// Fails when the transaction is no longer usable, when a savepoint begun inside it is still open,
    /// or when a cursor is reading from its connection.
    pub async fn native(&mut self) -> Result<NativeConnection<'_, DB>> {
        let guard = erased(self.level.pinned.lock()).await?;
        Ok(NativeConnection {
            guard,
            _hold: self.level.pinned.hold(Holder::Native),
            transaction: PhantomData,
        })
    }

    /// Run business logic in this transaction's callback context without committing it.
    /// Global `db::after_commit` registrations and queries without `tx` belong to this transaction during the closure.
    ///
    /// ```no_run
    /// # #[cfg(feature = "database-sqlite")]
    /// # async fn example(connection: laravel::db::Connection<laravel::db::sqlx::Sqlite>) -> laravel::Result<()> {
    /// let mut tx = connection.begin().await?;
    /// tx.scope(async |tx| {
    ///     tx.query("INSERT INTO notes (body) VALUES (?)").bind("A note").insert().await?;
    ///     laravel::db::after_commit(|| async { Ok(()) }).await?;
    ///     Ok(())
    /// }).await?;
    /// tx.commit().await?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    /// Returns the closure's error. The caller still owns commit or rollback.
    pub async fn scope<T, F>(&mut self, callback: F) -> Result<T>
    where
        F: AsyncFnOnce(&mut Transaction<'_, DB>) -> Result<T>,
    {
        callbacks::scope(
            Some(Arc::clone(&self.callbacks.frame)),
            async move { callback(self).await },
        )
        .await
    }

    /// Register an owned async callback directly on this transaction, including outside its scope.
    /// Callbacks wait for the outermost commit. A rollback discards them.
    ///
    /// ```no_run
    /// # #[cfg(feature = "database-sqlite")]
    /// # async fn example(connection: laravel::db::Connection<laravel::db::sqlx::Sqlite>) -> laravel::Result<()> {
    /// let tx = connection.begin().await?;
    /// tx.after_commit(|| async { Ok(()) }).await?;
    /// tx.commit().await?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    /// Rejects registration if the inherited parent context has been aborted.
    pub async fn after_commit<F, Fut>(&self, callback: F) -> Result<()>
    where
        F: FnOnce() -> Fut + Send + 'static,
        Fut: Future<Output = Result<()>> + Send + 'static,
    {
        callbacks::register(Some(Arc::clone(&self.callbacks.frame)), callback).await
    }

    /// Commit the transaction or release a savepoint. Modification state remains set after completion.
    ///
    /// # Errors
    /// Fails when the database cannot commit or release the savepoint, or when a savepoint begun inside
    /// this transaction is still open, which leaves the physical transaction unusable. An `AfterCommitError`
    /// means the commit succeeded but deferred work failed. Do not retry the transaction.
    pub async fn commit(self) -> Result<()> {
        if self.level.pinned.depth > 1 {
            return self.finish_commit().await;
        }

        // A root commit and the hand-off of its after-commit work run in a task of their own, so a caller
        // that stops waiting, such as a handler whose client disconnected, can't commit the data and drop
        // the work that depends on it...
        let Self {
            connection,
            level,
            active,
            callbacks,
            parent: _,
        } = self;
        let root = Transaction::<'static, DB> {
            connection,
            level,
            active,
            callbacks,
            parent: PhantomData,
        };
        let context = crate::context::Context::current();
        let work = context.as_ref().and_then(crate::context::Context::committed_work);
        let commit = async move {
            let _work = work;
            root.finish_commit().await
        };
        let span = tracing::Span::current();
        let task = match context {
            Some(context) => tokio::spawn(tracing::Instrument::instrument(context.scope(commit), span)),
            None => tokio::spawn(tracing::Instrument::instrument(commit, span)),
        };
        task.await.unwrap_or_else(|error| Err(error.into()))
    }

    async fn finish_commit(mut self) -> Result<()> {
        let shared = Arc::clone(&self.level.pinned.shared);
        let committed = erased(async {
            let mut physical = match self.level.pinned.lock().await {
                Ok(physical) => physical,
                Err(unusable) => return Ok(Err(unusable)),
            };
            // Interrupted lifecycle commands leave the entire physical transaction's state uncertain...
            shared.invalidated.set();
            let result = DB::TransactionManager::commit(&mut physical).await.map_err(Error::from);
            if result.as_ref().is_ok() || result.as_ref().is_err_and(rejected_by_database) {
                shared.invalidated.clear();
            }
            if result.is_ok() {
                physical.depth -= 1;
            }
            result.map(Ok)
        })
        .await;
        match committed {
            Ok(Ok(())) => {}
            Ok(Err(unusable)) => {
                self.rollback().await?;
                return Err(unusable);
            }
            Err(error) => {
                if rejected_by_database(&error) {
                    self.rollback_after_error(&error).await?;
                }
                return Err(error);
            }
        }

        // Return the connection to its pool before after-commit work, which may need it...
        drop(shared);
        self.level.open = false;
        drop(self.level);
        drop(self.active);
        self.callbacks.commit().await
    }

    /// Roll back the transaction or savepoint. Rolling back does not clear the scope's modification state.
    /// If a prior interrupted command or lost connection made the physical transaction unusable, the method
    /// discards it without issuing a rollback. That discard does not confirm server-side rollback.
    ///
    /// # Errors
    /// Fails when the database cannot roll back, or when a savepoint begun inside this transaction is
    /// still open, which leaves the physical transaction unusable.
    pub async fn rollback(mut self) -> Result<()> {
        let shared = Arc::clone(&self.level.pinned.shared);
        let rolled_back = erased(async {
            if shared.ensure_free().is_err() {
                // A cursor still holds the connection, so waiting for it could wait forever...
                shared.invalidated.set();
                return Ok(());
            }
            let mut physical = shared.physical.lock().await;
            if shared.invalidated.is_set() {
                return Ok(());
            }
            // Rolling back past an open savepoint would leave that savepoint's owner with a dead level...
            let innermost = self.level.pinned.ensure_innermost(&physical);
            shared.invalidated.set();
            innermost?;
            DB::TransactionManager::rollback(&mut physical).await?;
            physical.depth -= 1;
            shared.invalidated.clear();
            Ok(())
        })
        .await;
        self.level.open = false;
        rolled_back
    }

    pub(super) async fn rollback_after_error(self, error: &Error) -> Result<()> {
        self.level.pinned.shared.invalidated.record::<DB>(error);
        self.rollback().await
    }
}

impl<DB: Backend> ManagedTransaction for Transaction<'_, DB> {
    fn frame(&self) -> Arc<Frame> {
        Arc::clone(&self.callbacks.frame)
    }

    async fn commit(self) -> Result<()> {
        self.commit().await
    }

    async fn rollback_after_error(self, error: &Error) -> Result<()> {
        self.rollback_after_error(error).await
    }
}

/// Whether the server answered a commit with an error, so the transaction is still open there and
/// can roll back, unlike a lost connection, whose state is uncertain.
fn rejected_by_database(error: &Error) -> bool {
    !super::is_lost_connection(error)
        && error
            .downcast_ref::<sqlx::Error>()
            .is_some_and(|error| error.as_database_error().is_some())
}

/// A transaction's native `SQLx` connection, locked until this guard drops. See [`Transaction::native`].
pub struct NativeConnection<'t, DB: Backend> {
    guard: OwnedMutexGuard<Physical<DB>>,
    _hold: Hold<DB>,
    transaction: PhantomData<&'t mut ()>,
}

impl<DB: Backend> fmt::Debug for NativeConnection<'_, DB> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NativeConnection").field("backend", &DB::NAME).finish()
    }
}

impl<DB: Backend> Deref for NativeConnection<'_, DB> {
    type Target = DB::Connection;

    fn deref(&self) -> &Self::Target {
        &self.guard
    }
}

impl<DB: Backend> DerefMut for NativeConnection<'_, DB> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.guard
    }
}

/// A transaction's physical connection, shared by its savepoints and by the queries that join it.
///
/// It's held as a `dyn` [`Share`], whose `Send` and `Sync` come from the trait's bounds, so the
/// compiler's auto-trait check for every future that holds a transaction stops here. Walking down into
/// SQLx's connection types instead overflows the depth limit in application handlers.
pub(super) type Shared<DB> = dyn Share<DB>;

pub(super) trait Share<DB: Backend>: Send + Sync {
    fn state(&self) -> &SharedState<DB>;
}

impl<DB: Backend> Share<DB> for SharedState<DB> {
    fn state(&self) -> &SharedState<DB> {
        self
    }
}

impl<DB: Backend> Deref for Shared<DB> {
    type Target = SharedState<DB>;

    fn deref(&self) -> &Self::Target {
        self.state()
    }
}

pub(super) struct SharedState<DB: Backend> {
    physical: Arc<Mutex<Physical<DB>>>,
    invalidated: Arc<Invalidation>,
    /// What holds the connection beyond one statement, which a joined query would wait on forever.
    held: std::sync::Mutex<Option<Holder>>,
    /// PostgreSQL cursors dropped before they finished, to close before the next cursor opens.
    abandoned: std::sync::Mutex<Vec<String>>,
}

/// What holds a transaction's connection beyond one statement.
#[derive(Clone, Copy)]
pub(super) enum Holder {
    /// A [`NativeConnection`] guard.
    Native,
    /// A cursor streaming rows on the connection.
    Cursor,
}

impl<DB: Backend> SharedState<DB> {
    fn hold(&self, holder: Holder) {
        *self.held.lock().unwrap_or_else(PoisonError::into_inner) = Some(holder);
    }

    fn release(&self) {
        *self.held.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// Fail instead of waiting on a `Transaction::native` guard or a streaming cursor.
    fn ensure_free(&self) -> Result<()> {
        let held = *self.held.lock().unwrap_or_else(PoisonError::into_inner);
        let message = match held {
            None => return Ok(()),
            Some(Holder::Native) => {
                "the transaction's connection is locked by `Transaction::native`; drop that guard before running \
                 other queries"
            }
            Some(Holder::Cursor) => {
                "a cursor is reading from the transaction's connection, so other queries in the transaction can't \
                 run until it finishes or is dropped; read the rows with `select()` first, or page through them \
                 by key"
            }
        };
        Err(Error::msg(500, message))
    }
}

/// Share a pooled connection for a new root transaction.
pub(super) fn share<DB: Backend>(connection: PoolConnection<DB>) -> Pinned<DB> {
    let invalidated = Arc::<Invalidation>::default();
    let shared: Arc<Shared<DB>> = Arc::new(SharedState {
        physical: Arc::new(Mutex::new(Physical {
            connection,
            invalidated: Arc::clone(&invalidated),
            depth: 0,
        })),
        invalidated,
        held: std::sync::Mutex::default(),
        abandoned: std::sync::Mutex::default(),
    });
    Pinned {
        shared,
        failed: Arc::default(),
        depth: 0,
    }
}

/// One transaction level's view of the shared connection, with its own failure state, so rolling back
/// a failed savepoint leaves its parent usable. A newly shared connection is level zero.
pub(super) struct Pinned<DB: Backend> {
    shared: Arc<Shared<DB>>,
    /// The statement error that failed this level, after which PostgreSQL rejects other statements.
    failed: Arc<OnceLock<Error>>,
    pub(super) depth: usize,
}

impl<DB: Backend> Clone for Pinned<DB> {
    fn clone(&self) -> Self {
        Self {
            shared: Arc::clone(&self.shared),
            failed: Arc::clone(&self.failed),
            depth: self.depth,
        }
    }
}

impl<DB: Backend> Pinned<DB> {
    fn ensure_usable(&self) -> Result<()> {
        if self.shared.invalidated.is_set() {
            return Err(self.shared.invalidated.error());
        }
        if let Some(failed) = self.failed.get() {
            return Err(Error::msg(
                500,
                format!(
                    "the database rejects further statements in this transaction until it rolls back to before \
                     the failure, such as by returning the error from a `db::transaction` closure. The query {}",
                    describe(failed)
                ),
            )
            .without_location());
        }
        Ok(())
    }

    /// Lock the connection for a statement in this level. Fails instead of waiting on a
    /// `Transaction::native` guard or a streaming cursor, and while a savepoint inside this level is
    /// open, because the statement would run in that savepoint.
    pub(super) async fn lock(&self) -> Result<OwnedMutexGuard<Physical<DB>>> {
        let physical = self.lock_usable().await?;
        self.ensure_innermost(&physical)?;
        Ok(physical)
    }

    /// Lock the connection to read from a server-side cursor this level declared. A savepoint begun
    /// since then doesn't affect the cursor, but the level must still be open.
    pub(super) async fn lock_for_cursor(&self) -> Result<OwnedMutexGuard<Physical<DB>>> {
        let physical = self.lock_usable().await?;
        if physical.depth < self.depth {
            return Err(Error::msg(500, ENDED));
        }
        Ok(physical)
    }

    async fn lock_usable(&self) -> Result<OwnedMutexGuard<Physical<DB>>> {
        self.shared.ensure_free()?;
        let physical = Arc::clone(&self.shared.physical).lock_owned().await;
        self.ensure_usable()?;
        Ok(physical)
    }

    /// Refuse to use this level while a savepoint inside it is open, such as one that another branch
    /// of a `join!` began. A statement would run in that savepoint, and a commit would release it.
    fn ensure_innermost(&self, physical: &Physical<DB>) -> Result<()> {
        match physical.depth.cmp(&self.depth) {
            std::cmp::Ordering::Equal => Ok(()),
            std::cmp::Ordering::Greater => Err(Error::msg(
                500,
                "a nested transaction on this connection is still open; finish it first, and don't run \
                 work in a transaction concurrently with a nested transaction, such as in `join!`",
            )),
            std::cmp::Ordering::Less => Err(Error::msg(500, ENDED)),
        }
    }

    /// Mark the locked connection held beyond one statement, so other queries fail instead of waiting.
    pub(super) fn hold(&self, holder: Holder) -> Hold<DB> {
        self.shared.hold(holder);
        Hold {
            shared: Arc::clone(&self.shared),
        }
    }

    /// Mark a statement in flight. [`Self::settle`] clears the mark once the database answers, so a
    /// statement canceled before then leaves the transaction unusable, because it may or may not have run.
    pub(super) fn start(&self, location: &'static Location<'static>) {
        let invalidated = &self.shared.invalidated;
        *invalidated.in_flight_at.lock().unwrap_or_else(PoisonError::into_inner) = Some(location);
        invalidated.in_flight.store(true, Ordering::Release);
    }

    pub(super) fn settle(&self) {
        self.shared.invalidated.in_flight.store(false, Ordering::Release);
    }

    /// Queue a PostgreSQL cursor dropped before it finished, to close before the next cursor opens.
    pub(super) fn abandon_cursor(&self, name: String) {
        self.shared
            .abandoned
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(name);
    }

    pub(super) fn take_abandoned_cursors(&self) -> Vec<String> {
        std::mem::take(&mut *self.shared.abandoned.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Track a failed statement: some errors invalidate the physical transaction, and some fail this level.
    pub(super) fn record(&self, error: &Error) {
        self.shared.invalidated.record::<DB>(error);
        if DB::aborts_transaction_scope(error) {
            let _ = self.failed.set(error.clone());
        }
    }
}

const ENDED: &str = "this transaction already ended with an enclosing transaction";

/// Releases a hold on the transaction's connection when dropped.
pub(super) struct Hold<DB: Backend> {
    shared: Arc<Shared<DB>>,
}

impl<DB: Backend> Drop for Hold<DB> {
    fn drop(&mut self) {
        self.shared.release();
    }
}

/// What a transaction's callback frame keeps for the queries that join it. It holds the connection
/// weakly, so a frame captured in a context doesn't keep the connection checked out.
struct Handle<DB: Backend> {
    shared: Weak<Shared<DB>>,
    failed: Arc<OnceLock<Error>>,
    depth: usize,
}

/// The transaction level that a connection's queries join in the current task.
pub(super) struct Joined<DB: Backend> {
    pub(super) pinned: Pinned<DB>,
    pub(super) frame: Arc<Frame>,
}

impl<DB: Backend> Joined<DB> {
    pub(super) fn from_frame(frame: Arc<Frame>) -> Option<Self> {
        let handle = frame
            .handle::<Handle<DB>>()
            .expect("a connection's transactions use the connection's backend");
        let pinned = Pinned {
            shared: handle.shared.upgrade()?,
            failed: Arc::clone(&handle.failed),
            depth: handle.depth,
        };
        Some(Self { pinned, frame })
    }
}

/// One level of a transaction: the root, or a savepoint. An unfinished level rolls back on drop.
struct Level<DB: Backend> {
    pinned: Pinned<DB>,
    open: bool,
}

impl<DB: Backend> Drop for Level<DB> {
    fn drop(&mut self) {
        if !self.open {
            return;
        }
        let shared = &self.pinned.shared;
        let Ok(mut physical) = shared.physical.try_lock() else {
            // A statement is still in flight, so the connection's state is uncertain...
            shared.invalidated.set();
            return;
        };
        if shared.invalidated.is_set() {
            return;
        }
        if physical.depth == self.pinned.depth {
            // Some drivers, such as SQLite's, only queue the rollback here, so the level's own depth
            // records that it ended...
            DB::TransactionManager::start_rollback(&mut physical);
            physical.depth -= 1;
        } else if physical.depth > self.pinned.depth {
            shared.invalidated.set();
        }
    }
}

pub(super) struct Physical<DB: Backend> {
    connection: PoolConnection<DB>,
    invalidated: Arc<Invalidation>,
    /// The transaction levels open on the connection. Unlike the driver's depth, it changes as soon as
    /// a dropped level queues its rollback.
    depth: usize,
}

impl<DB: Backend> Deref for Physical<DB> {
    type Target = DB::Connection;

    fn deref(&self) -> &Self::Target {
        &self.connection
    }
}

impl<DB: Backend> DerefMut for Physical<DB> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.connection
    }
}

impl<DB: Backend> Drop for Physical<DB> {
    fn drop(&mut self) {
        if self.invalidated.is_set() {
            // Uncertain server state cannot be repaired with the driver's current transaction depth...
            self.connection.close_on_drop();
        }
    }
}

/// Erase a future that locks or drives the physical connection, so its connection internals stay out...
/// of every caller's future type, where rustc's layout and `Send` checks would walk them...
fn erased<'a, T>(future: impl Future<Output = T> + Send + 'a) -> futures_util::future::BoxFuture<'a, T> {
    Box::pin(future)
}
