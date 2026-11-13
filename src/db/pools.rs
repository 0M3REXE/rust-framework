use std::any::Any;
use std::borrow::Cow;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::future::{BoxFuture, join_all};
use sqlx::pool::{PoolConnection, PoolOptions};
use sqlx::{Connection as _, Pool, SqlStr};
use sqlx_core::transaction::TransactionManager;
use tokio::sync::OnceCell;

use crate::config::database::{ConnectionConfig, Endpoint, Source};
use crate::{Error, Result};

use super::routing::RoutingState;
use super::{Backend, Driver, Entry};

trait ManagedPools: Any + Send + Sync {
    fn retire(&self);
    fn close(&self) -> BoxFuture<'_, ()>;
    fn drained(&self) -> bool;
}

impl<DB: Backend> ManagedPools for Vec<Pool<DB>> {
    fn retire(&self) {
        for pool in self {
            let closing = pool.is_closed();
            // Initiate closure even if there is no runtime available to await the drain...
            drop(pool.close());
            if !closing && let Ok(runtime) = tokio::runtime::Handle::try_current() {
                let pool = pool.clone();
                runtime.spawn(async move { pool.close().await });
            }
        }
    }

    fn close(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {
            join_all(self.iter().map(Pool::close)).await;
        })
    }

    fn drained(&self) -> bool {
        self.iter().all(|pool| pool.is_closed() && pool.size() == 0)
    }
}

#[derive(Default)]
pub(super) struct Lifecycle(Mutex<Resources>);

#[derive(Default)]
struct Resources {
    closed: bool,
    pools: Vec<Arc<dyn ManagedPools>>,
}

impl Lifecycle {
    fn register(&self, pools: &Arc<dyn ManagedPools>) -> Result<()> {
        let accepted = {
            let mut resources = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            if resources.closed {
                false
            } else {
                resources.pools.retain(|pool| !pool.drained());
                resources.pools.push(Arc::clone(pools));
                true
            }
        };
        if !accepted {
            pools.retire();
            return Err(sqlx::Error::PoolClosed.into());
        }
        Ok(())
    }

    fn forget(&self, pools: &Arc<dyn ManagedPools>) {
        let mut resources = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        resources
            .pools
            .retain(|tracked| !std::ptr::addr_eq(Arc::as_ptr(tracked), Arc::as_ptr(pools)));
    }

    fn is_closed(&self) -> bool {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).closed
    }

    pub(super) fn shutdown(&self) -> impl Future<Output = ()> + Send + use<> {
        let pools = {
            let mut resources = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            resources.closed = true;
            resources.pools.clone()
        };
        // Close every pool before waiting for any connection, so cancellation cannot reopen admission...
        for pool in &pools {
            pool.retire();
        }
        async move {
            join_all(pools.iter().map(|pool| pool.close())).await;
        }
    }
}

/// How a connection's pools connect.
#[derive(Clone)]
pub(super) enum Mode {
    /// As the connection's configuration says.
    Configured,
    /// For a test that refreshes the database: one physical connection per pool, never replaced,
    /// to `database` instead of the configured one when it's set. When `pinned`, the connection
    /// begins a transaction as it connects and never commits it.
    Test {
        database: Option<Arc<Source>>,
        pinned: bool,
    },
}

impl Mode {
    /// The database that replaces the connection's configured one.
    pub(super) fn database(&self) -> Option<&Source> {
        match self {
            Self::Test { database, .. } => database.as_deref(),
            Self::Configured => None,
        }
    }
}

pub(super) struct Pools {
    pub(super) writer: Group,
    /// Readers, when the configuration names them. Reads use the writer otherwise.
    pub(super) reader: Option<Group>,
    /// A connection of their own for handles outside the transaction, which a pinned writer's one
    /// connection can't give them while a transaction holds it. SQLite has none, so those handles
    /// use the writer.
    pub(super) outside_transaction: Option<Group>,
}

impl Pools {
    pub(super) fn new(mode: Mode, config: &ConnectionConfig) -> Self {
        let reader = (matches!(mode, Mode::Configured) && config.read.is_some()).then(|| Group::new(mode.clone()));
        let outside_transaction = (matches!(mode, Mode::Test { pinned: true, .. }) && !is_sqlite(&config.source))
            .then(|| Group::new(mode.clone()));
        Self {
            writer: Group::new(mode),
            reader,
            outside_transaction,
        }
    }

    pub(super) const fn mode(&self) -> &Mode {
        &self.writer.mode
    }

    fn groups(&self) -> impl Iterator<Item = &Group> {
        [
            Some(&self.writer),
            self.reader.as_ref(),
            self.outside_transaction.as_ref(),
        ]
        .into_iter()
        .flatten()
    }

    pub(super) fn retire(&self) {
        self.groups().for_each(Group::retire);
    }

    pub(super) fn release(&self, lifecycle: &Lifecycle) {
        self.groups().for_each(|group| group.release(lifecycle));
    }

    pub(super) async fn close(&self) {
        self.retire();
        for group in self.groups() {
            if let Some(pools) = group.pools.get() {
                pools.close().await;
            }
        }
    }
}

pub(super) struct Group {
    id: u64,
    mode: Mode,
    pools: OnceCell<Arc<dyn ManagedPools>>,
    preferred: AtomicUsize,
    retired: AtomicBool,
    shared: AtomicBool,
}

impl Group {
    fn new(mode: Mode) -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        Self {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            mode,
            pools: OnceCell::new(),
            preferred: AtomicUsize::new(0),
            retired: AtomicBool::new(false),
            shared: AtomicBool::new(false),
        }
    }

    async fn pools<DB: Backend>(&self, entry: &Entry, endpoint: Option<&Endpoint>) -> Result<&Vec<Pool<DB>>> {
        if entry.lifecycle.is_closed() || self.retired.load(Ordering::Acquire) {
            return Err(sqlx::Error::PoolClosed.into());
        }
        let pools = self
            .pools
            .get_or_try_init(|| async {
                let pools = Arc::new(lazy_pools::<DB>(entry, endpoint, &self.mode)?) as Arc<dyn ManagedPools>;
                entry.lifecycle.register(&pools)?;
                Ok::<_, Error>(pools)
            })
            .await?;

        if self.retired.load(Ordering::Acquire) || entry.lifecycle.is_closed() {
            pools.retire();
            return Err(sqlx::Error::PoolClosed.into());
        }

        (&**pools as &dyn Any)
            .downcast_ref::<Vec<Pool<DB>>>()
            .ok_or_else(|| crate::error::fail("database pool backend mismatch"))
    }

    fn preferred(&self, state: Option<&RoutingState>, count: usize) -> Result<usize> {
        let Some(state) = state else {
            return Ok(self.preferred.load(Ordering::Acquire));
        };
        let mut reader = state.reader.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((id, index)) = *reader
            && id == self.id
        {
            return Ok(index);
        }
        let index = random_index(count)?;
        *reader = Some((self.id, index));
        Ok(index)
    }

    pub(super) async fn pool<DB: Backend>(
        &self,
        entry: &Entry,
        endpoint: Option<&Endpoint>,
        state: Option<&RoutingState>,
    ) -> Result<Pool<DB>> {
        let pools = self.pools::<DB>(entry, endpoint).await?;
        self.shared.store(true, Ordering::Release);
        Ok(pools[self.preferred(state, pools.len())?].clone())
    }

    pub(super) async fn acquire<DB: Backend>(
        &self,
        entry: &Entry,
        endpoint: Option<&Endpoint>,
        state: Option<&RoutingState>,
    ) -> Result<PoolConnection<DB>> {
        let pools = self.pools::<DB>(entry, endpoint).await?;
        let start = self.preferred(state, pools.len())?;
        let mut last_error = sqlx::Error::PoolClosed;
        for offset in 0..pools.len() {
            let index = (start + offset) % pools.len();
            // SQLx's acquire future holds its whole connect and TLS handshake. Erasing its type keeps...
            // that depth out of every future that acquires, which rustc's layout and `Send` checks walk...
            let acquire: BoxFuture<'static, sqlx::Result<PoolConnection<DB>>> = Box::pin(pools[index].acquire());
            match acquire.await {
                Ok(connection) => {
                    if let Some(state) = state {
                        *state.reader.lock().unwrap_or_else(PoisonError::into_inner) = Some((self.id, index));
                    } else {
                        self.preferred.store(index, Ordering::Release);
                    }
                    return Ok(connection);
                }
                Err(error) => last_error = error,
            }
            if self.retired.load(Ordering::Acquire) {
                break;
            }
        }

        // A pool with no connection timed out connecting, not waiting for a connection in use.
        let held = pools.iter().any(|pool| pool.size() > 0);
        let context =
            if matches!(self.mode, Mode::Test { .. }) && held && matches!(last_error, sqlx::Error::PoolTimedOut) {
                format!(
                    "couldn't acquire a connection to database `{}`: a test that refreshes the database runs on \
                 one connection, and an unfinished transaction or query is holding it",
                    entry.name
                )
            } else {
                format!("couldn't acquire a connection to database `{}`", entry.name)
            };
        Err(anyhow::Error::new(last_error).context(context).into())
    }

    fn retire(&self) {
        self.retired.store(true, Ordering::Release);
        if let Some(pools) = self.pools.get() {
            pools.retire();
        }
    }

    fn release(&self, lifecycle: &Lifecycle) {
        let Some(pools) = self.pools.get() else {
            return;
        };
        if self.shared.load(Ordering::Acquire) {
            // Closing would fail the application's native clones, which close when it drops the last one...
            lifecycle.forget(pools);
        } else {
            pools.retire();
        }
    }
}

fn lazy_pools<DB: Backend>(entry: &Entry, endpoint: Option<&Endpoint>, mode: &Mode) -> Result<Vec<Pool<DB>>> {
    let config = &entry.config;
    // A test's own database replaces the connection's, on its own host.
    let (endpoint, source) = match (mode.database(), endpoint.and_then(|endpoint| endpoint.url.as_ref())) {
        (Some(database), _) => (None, Cow::Borrowed(database)),
        (None, Some(url)) => (endpoint, Cow::Owned(Source::Url(url.clone()))),
        (None, None) => (endpoint, Cow::Borrowed(&config.source)),
    };
    if !DB::accepts(&source) {
        return Err(crate::error::fail(format!(
            "database endpoint for `{}` doesn't use {}",
            entry.name,
            DB::NAME
        )));
    }
    if config.max_connections == 0 {
        return Err(crate::error::fail(
            "database `max_connections` must be greater than zero",
        ));
    }

    shuffled_hosts(endpoint)?
        .into_iter()
        .map(|host| {
            let options = DB::options(&source, &entry.base_path, host)?;
            let statements = Arc::new(config.init_sql.clone());
            let pool = match mode {
                Mode::Configured => PoolOptions::<DB>::new()
                    .max_connections(config.max_connections)
                    .acquire_timeout(*config.acquire_timeout)
                    .idle_timeout(config.idle_timeout.map(Duration::from))
                    .max_lifetime(config.max_lifetime.map(Duration::from))
                    // SQLx pings every connection it hands out by default, a round trip per query.
                    // Ping only a connection that sat idle long enough for the server or a proxy to drop it.
                    .test_before_acquire(false)
                    .before_acquire(|connection, metadata| {
                        Box::pin(async move {
                            if metadata.idle_for > PING_IDLE_AFTER {
                                connection.ping().await?;
                            }
                            Ok(true)
                        })
                    })
                    .after_connect(move |connection, _| {
                        let statements = Arc::clone(&statements);
                        Box::pin(async move { DB::initialize(connection, &statements).await })
                    }),
                Mode::Test { pinned, .. } => test_pool(config, statements, *pinned),
            };
            Ok(pool.min_connections(0).connect_lazy_with(options))
        })
        .collect()
}

/// How long a pooled connection may sit idle before it's pinged on checkout.
const PING_IDLE_AFTER: Duration = Duration::from_mins(1);

/// How long a test waits for its one connection, which only an unfinished transaction or query
/// can hold.
const TEST_ACQUIRE_TIMEOUT: Duration = Duration::from_secs(5);

const SAVEPOINT: &[SqlStr] = &[SqlStr::from_static("SAVEPOINT laravel_checkout")];
const RELEASE: &[SqlStr] = &[SqlStr::from_static("RELEASE SAVEPOINT laravel_checkout")];
const ROLL_BACK: &[SqlStr] = &[
    SqlStr::from_static("ROLLBACK TO SAVEPOINT laravel_checkout"),
    SqlStr::from_static("RELEASE SAVEPOINT laravel_checkout"),
];

/// A test's pool: one physical connection that's never replaced, so a pinned connection's
/// transaction lasts as long as the test.
///
/// A failed statement aborts a PostgreSQL transaction, so a query that fails on purpose, such as
/// an insert that violates a unique index, would break every later query in the test. On
/// PostgreSQL, a pinned connection runs each checkout in a savepoint, which keeps a failure to the
/// checkout, as it would be outside tests.
fn test_pool<DB: Backend>(config: &ConnectionConfig, statements: Arc<Vec<SqlStr>>, pinned: bool) -> PoolOptions<DB> {
    let savepoint = pinned && matches!(DB::DRIVER, Driver::Postgres);
    let pool = PoolOptions::<DB>::new()
        .max_connections(1)
        .acquire_timeout((*config.acquire_timeout).min(TEST_ACQUIRE_TIMEOUT))
        .idle_timeout(None)
        .max_lifetime(None)
        .after_connect(move |connection, _| {
            let statements = Arc::clone(&statements);
            Box::pin(async move {
                DB::initialize(connection, &statements).await?;
                if pinned {
                    DB::TransactionManager::begin(connection, None).await?;
                }
                // A new connection goes straight to its first checkout, without `before_acquire`.
                if savepoint {
                    DB::initialize(connection, SAVEPOINT).await?;
                }
                Ok(())
            })
        });
    if !savepoint {
        return pool;
    }

    // The hooks don't fail: SQLx closes a connection whose hook fails, which would lose the test's
    // writes. A broken connection fails the test's next query instead.
    pool.before_acquire(|connection, _| {
        Box::pin(async move {
            let _ = DB::initialize(connection, SAVEPOINT).await;
            Ok(true)
        })
    })
    .after_release(|connection, _| {
        Box::pin(async move {
            // Only rolling back to the savepoint ends an aborted transaction's failed state.
            if DB::initialize(connection, RELEASE).await.is_err() {
                let _ = DB::initialize(connection, ROLL_BACK).await;
            }
            Ok(true)
        })
    })
}

/// SQLite allows one writer, and a test's transaction writes from its start, so a second connection
/// to the test's database could never write.
fn is_sqlite(source: &Source) -> bool {
    #[cfg(feature = "database-sqlite")]
    if sqlx::Sqlite::accepts(source) {
        return true;
    }
    let _ = source;
    false
}

fn shuffled_hosts(endpoint: Option<&Endpoint>) -> Result<Vec<Option<&str>>> {
    let mut hosts: Vec<Option<&str>> = match endpoint {
        Some(endpoint) if !endpoint.hosts.is_empty() => endpoint.hosts.iter().map(|host| Some(host.as_str())).collect(),
        _ => vec![None],
    };
    for last in (1..hosts.len()).rev() {
        hosts.swap(last, random_index(last + 1)?);
    }

    Ok(hosts)
}

fn random_index(count: usize) -> Result<usize> {
    if count == 1 {
        return Ok(0);
    }
    let mut bytes = [0; size_of::<usize>()];
    getrandom::fill(&mut bytes).map_err(|_| crate::error::fail("couldn't randomize database hosts"))?;
    Ok(usize::from_ne_bytes(bytes) % count)
}
