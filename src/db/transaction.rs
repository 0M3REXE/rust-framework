use std::fmt;
use std::marker::PhantomData;
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};

use sqlx::pool::PoolConnection;
use sqlx_core::transaction::TransactionManager;
use tokio::sync::{Mutex, MutexGuard, OwnedMutexGuard};

use crate::{Error, Result};

use super::callbacks::{self, Callbacks, Frame};
use super::query::Source;
use super::routing::ActiveTransaction;
use super::{Backend, Connection, Query};

#[derive(Default)]
pub(super) struct Invalidation(AtomicBool);

impl Invalidation {
    pub(super) fn is_set(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    fn set(&self) {
        self.0.store(true, Ordering::Release);
    }

    fn clear(&self) {
        self.0.store(false, Ordering::Release);
    }

    pub(super) fn record<DB: Backend>(&self, error: &Error) {
        if DB::invalidates_transaction(error) || super::is_lost_connection(error) {
            self.set();
        }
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
            .field("level", &self.level.depth)
            .finish_non_exhaustive()
    }
}

impl<'c, DB: Backend> Transaction<'c, DB> {
    /// Begin a root transaction at depth one on a newly shared connection, or a savepoint at `depth`
    /// inside the level `outer` belongs to, whose frame is `parent`.
    pub(super) async fn new(
        connection: Connection<DB>,
        outer: Pinned<DB>,
        depth: usize,
        parent: Option<Arc<Frame>>,
    ) -> Result<Self> {
        let shared = Arc::clone(&outer.shared);
        let failed = Arc::new(AtomicBool::new(false));
        let handle = Handle {
            shared: Arc::downgrade(&shared),
            failed: Arc::clone(&failed),
            depth,
        };
        let callbacks = Callbacks::new(connection.entry.id, Box::new(handle), parent)?;

        erased(async {
            let mut physical = outer.lock().await?;
            if DB::TransactionManager::get_transaction_depth(&physical) + 1 != depth {
                // Another branch of a `join!` holds a savepoint open on the connection...
                return Err(Error::msg(
                    500,
                    "transactions on one connection can't run concurrently, such as in `join!`; run them one \
                     after another",
                ));
            }
            // An interrupted begin leaves server state uncertain, including the parent of a savepoint...
            shared.invalidated.set();
            DB::TransactionManager::begin(&mut physical, None).await?;
            shared.invalidated.clear();
            Ok(())
        })
        .await?;

        let active = ActiveTransaction::new(connection.entry.routing());
        Ok(Self {
            connection,
            level: Level {
                pinned: Pinned { shared, failed },
                depth,
                open: true,
            },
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
        self.level.depth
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
            self.level.depth + 1,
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
    ///     .execute(&mut *tx.native().await)
    ///     .await?;
    /// tx.commit().await?;
    /// # Ok(()) }
    /// ```
    pub async fn native(&mut self) -> NativeConnection<'_, DB> {
        let shared = &*self.level.pinned.shared;
        let guard = erased(shared.physical.lock()).await;
        shared.native.store(true, Ordering::Release);
        NativeConnection {
            guard,
            native: &shared.native,
        }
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
    /// this transaction is still open. An `AfterCommitError` means the commit succeeded but deferred work
    /// failed. Do not retry the transaction.
    pub async fn commit(mut self) -> Result<()> {
        let shared = Arc::clone(&self.level.pinned.shared);
        let committed = erased(async {
            let mut physical = shared.physical.lock().await;
            if let Err(unusable) = self.level.pinned.ensure_usable() {
                return Ok(Err(unusable));
            }
            self.level.ensure_innermost(&physical)?;
            // Interrupted lifecycle commands leave the entire physical transaction's state uncertain...
            shared.invalidated.set();
            let result = DB::TransactionManager::commit(&mut physical).await.map_err(Error::from);
            if result.as_ref().is_ok() || result.as_ref().is_err_and(rejected_by_database) {
                shared.invalidated.clear();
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
            let mut physical = shared.physical.lock().await;
            if shared.invalidated.is_set() {
                return Ok(());
            }
            // Rolling back past an open savepoint would leave that savepoint's owner with a dead level...
            let innermost = self.level.ensure_innermost(&physical);
            shared.invalidated.set();
            innermost?;
            DB::TransactionManager::rollback(&mut physical).await?;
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
    guard: MutexGuard<'t, Physical<DB>>,
    native: &'t AtomicBool,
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

impl<DB: Backend> Drop for NativeConnection<'_, DB> {
    fn drop(&mut self) {
        self.native.store(false, Ordering::Release);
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
    /// Whether `Transaction::native` has locked the connection, which a joined query would wait on forever.
    native: AtomicBool,
}

/// Share a pooled connection for a new root transaction.
pub(super) fn share<DB: Backend>(connection: PoolConnection<DB>) -> Pinned<DB> {
    let invalidated = Arc::<Invalidation>::default();
    let shared: Arc<Shared<DB>> = Arc::new(SharedState {
        physical: Arc::new(Mutex::new(Physical {
            connection,
            invalidated: Arc::clone(&invalidated),
        })),
        invalidated,
        native: AtomicBool::new(false),
    });
    Pinned {
        shared,
        failed: Arc::default(),
    }
}

/// One transaction level's view of the shared connection, with its own failure state, so rolling back
/// a failed savepoint leaves its parent usable.
pub(super) struct Pinned<DB: Backend> {
    shared: Arc<Shared<DB>>,
    failed: Arc<AtomicBool>,
}

impl<DB: Backend> Clone for Pinned<DB> {
    fn clone(&self) -> Self {
        Self {
            shared: Arc::clone(&self.shared),
            failed: Arc::clone(&self.failed),
        }
    }
}

impl<DB: Backend> Pinned<DB> {
    fn ensure_usable(&self) -> Result<()> {
        if self.shared.invalidated.is_set() {
            return Err(Error::msg(
                500,
                "this physical transaction is no longer usable; discard it before continuing",
            ));
        }
        if self.failed.load(Ordering::Acquire) {
            return Err(Error::msg(
                500,
                "this transaction scope failed; roll it back before continuing",
            ));
        }
        Ok(())
    }

    /// Lock the connection for one statement. Fails instead of waiting on a `Transaction::native` guard.
    pub(super) async fn lock(&self) -> Result<OwnedMutexGuard<Physical<DB>>> {
        if self.shared.native.load(Ordering::Acquire) {
            return Err(Error::msg(
                500,
                "the transaction's connection is locked by `Transaction::native`; drop that guard before running \
                 other queries",
            ));
        }
        let physical = Arc::clone(&self.shared.physical).lock_owned().await;
        self.ensure_usable()?;
        Ok(physical)
    }

    /// Track a failed statement: some errors invalidate the physical transaction, and some fail this level.
    pub(super) fn record(&self, error: &Error) {
        self.shared.invalidated.record::<DB>(error);
        if DB::aborts_transaction_scope(error) {
            self.failed.store(true, Ordering::Release);
        }
    }
}

/// What a transaction's callback frame keeps for the queries that join it. It holds the connection
/// weakly, so a frame captured in a context doesn't keep the connection checked out.
struct Handle<DB: Backend> {
    shared: Weak<Shared<DB>>,
    failed: Arc<AtomicBool>,
    depth: usize,
}

/// The transaction level that a connection's queries join in the current task.
pub(super) struct Joined<DB: Backend> {
    pub(super) pinned: Pinned<DB>,
    pub(super) depth: usize,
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
        };
        let depth = handle.depth;
        Some(Self { pinned, depth, frame })
    }
}

/// One level of a transaction: the root, or a savepoint. An unfinished level rolls back on drop.
struct Level<DB: Backend> {
    pinned: Pinned<DB>,
    depth: usize,
    open: bool,
}

impl<DB: Backend> Level<DB> {
    /// Refuse to finish this level while a savepoint inside it is open, such as one that another
    /// branch of a `join!` began. Committing would release that savepoint instead of this level.
    fn ensure_innermost(&self, physical: &DB::Connection) -> Result<()> {
        let depth = DB::TransactionManager::get_transaction_depth(physical);
        if depth == self.depth {
            return Ok(());
        }
        let message = if depth > self.depth {
            "a savepoint begun inside this transaction is still open; finish it first, and don't run \
             transactions on one connection concurrently, such as in `join!`"
        } else {
            "this transaction already ended with an enclosing transaction"
        };
        Err(Error::msg(500, message))
    }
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
        let depth = DB::TransactionManager::get_transaction_depth(&physical);
        if depth == self.depth {
            DB::TransactionManager::start_rollback(&mut physical);
        } else if depth > self.depth {
            shared.invalidated.set();
        }
    }
}

pub(super) struct Physical<DB: Backend> {
    connection: PoolConnection<DB>,
    invalidated: Arc<Invalidation>,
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
