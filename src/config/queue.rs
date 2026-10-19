//! The `queue` configuration section: named connections that keep queued jobs, and where failed
//! jobs are kept.

use std::collections::BTreeMap;

use super::Env;

/// The queue: any number of named connections, each using a driver.
///
/// | Field | Variable | Default |
/// | --- | --- | --- |
/// | `default` | `QUEUE_CONNECTION` | `database` |
/// | `connections` | | `database`, `sync` and `null` |
/// | `failed` | `DB_QUEUE_FAILED_CONNECTION`, `DB_QUEUE_FAILED_TABLE` | The `failed_jobs` table |
///
/// The `database` connection reads `DB_QUEUE_CONNECTION`, `DB_QUEUE_TABLE` and `DB_QUEUE`.
/// No connection is opened while reading configuration.
///
/// ```
/// use laravel::config::Env;
/// use laravel::config::queue::{DatabaseQueue, Queue};
///
/// pub fn config(env: &Env) -> Queue {
///     let mut queue = Queue::from_env(env);
///
///     queue.add_connection("reports", DatabaseQueue::new().connection("reporting").queue("reports"));
///
///     queue
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Queue {
    /// The name of the connection jobs are dispatched to unless they choose another.
    pub default: String,
    /// Connection definitions, keyed by arbitrary application-defined names.
    pub connections: BTreeMap<String, ConnectionConfig>,
    /// Where jobs that have failed for good are kept, so they can be retried.
    pub failed: FailedJobs,
}

impl Default for Queue {
    fn default() -> Self {
        let mut queue = Self {
            default: "database".into(),
            connections: BTreeMap::new(),
            failed: FailedJobs::default(),
        };
        queue
            .add_connection("database", DatabaseQueue::new())
            .add_connection("sync", ConnectionConfig::Sync)
            .add_connection("null", ConnectionConfig::Null);

        queue
    }
}

impl Queue {
    /// Read the section from the environment, over its defaults.
    pub fn from_env(env: &Env) -> Self {
        let mut queue = Self::default();
        queue.default = env.get("QUEUE_CONNECTION").unwrap_or(queue.default);
        queue.add_connection("database", DatabaseQueue::from_env(env));
        queue.failed = DatabaseFailedJobs::from_env(env).into();

        queue
    }

    /// Add a named connection, replacing any connection with the same name.
    ///
    /// ```
    /// use laravel::config::queue::{ConnectionConfig, DatabaseQueue, Queue};
    ///
    /// let mut queue = Queue::default();
    /// queue.add_connection("testing", ConnectionConfig::Sync);
    /// queue.add_connection("reports", DatabaseQueue::new().table("report_jobs"));
    /// ```
    pub fn add_connection(&mut self, name: impl Into<String>, connection: impl Into<ConnectionConfig>) -> &mut Self {
        self.connections.insert(name.into(), connection.into());

        self
    }
}

/// How a named connection keeps its jobs.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ConnectionConfig {
    /// In a database table, which the application creates with the jobs table schema.
    Database(DatabaseQueue),
    /// Nowhere: each job runs as it's dispatched, in the dispatching process.
    Sync,
    /// Nowhere: each job is discarded. Useful for turning queued work off.
    Null,
}

impl ConnectionConfig {
    /// The connection's driver: `database`, `sync` or `null`.
    #[must_use]
    pub const fn driver(&self) -> &str {
        match self {
            Self::Database(_) => "database",
            Self::Sync => "sync",
            Self::Null => "null",
        }
    }
}

impl From<DatabaseQueue> for ConnectionConfig {
    fn from(queue: DatabaseQueue) -> Self {
        Self::Database(queue)
    }
}

/// A connection keeping jobs in a database table: the `database` driver.
///
/// ```
/// use laravel::config::queue::DatabaseQueue;
///
/// let queue = DatabaseQueue::new().connection("reporting").table("report_jobs").queue("reports");
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseQueue {
    /// The database connection's name, or `None` for the default connection.
    pub connection: Option<String>,
    /// The table, optionally qualified by its schema, as `queue.jobs`.
    pub table: String,
    /// The queue jobs join unless they name another.
    pub queue: String,
}

impl DatabaseQueue {
    /// A connection using the default database connection, the `jobs` table and the `default` queue.
    #[must_use]
    pub fn new() -> Self {
        Self {
            connection: None,
            table: "jobs".into(),
            queue: "default".into(),
        }
    }

    /// A connection using `DB_QUEUE_CONNECTION`, `DB_QUEUE_TABLE` and `DB_QUEUE`, when they're set.
    pub fn from_env(env: &Env) -> Self {
        let queue = Self::new();

        Self {
            connection: env.get("DB_QUEUE_CONNECTION").or(queue.connection),
            table: env.get("DB_QUEUE_TABLE").unwrap_or(queue.table),
            queue: env.get("DB_QUEUE").unwrap_or(queue.queue),
        }
    }

    /// Use a named database connection rather than the default one.
    #[must_use]
    pub fn connection(mut self, name: impl Into<String>) -> Self {
        self.connection = Some(name.into());
        self
    }

    /// Use another table.
    #[must_use]
    pub fn table(mut self, table: impl Into<String>) -> Self {
        self.table = table.into();
        self
    }

    /// Use another default queue.
    #[must_use]
    pub fn queue(mut self, queue: impl Into<String>) -> Self {
        self.queue = queue.into();
        self
    }
}

impl Default for DatabaseQueue {
    fn default() -> Self {
        Self::new()
    }
}

/// Where jobs that have failed for good are kept.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum FailedJobs {
    /// In a database table, which the application creates with the failed jobs table schema.
    Database(DatabaseFailedJobs),
    /// Nowhere: a job that fails for good is reported, then discarded.
    Null,
}

impl Default for FailedJobs {
    fn default() -> Self {
        Self::Database(DatabaseFailedJobs::new())
    }
}

impl From<DatabaseFailedJobs> for FailedJobs {
    fn from(failed: DatabaseFailedJobs) -> Self {
        Self::Database(failed)
    }
}

/// Failed jobs kept in a database table.
///
/// ```
/// use laravel::config::queue::DatabaseFailedJobs;
///
/// let failed = DatabaseFailedJobs::new().connection("reporting").table("failed_report_jobs");
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseFailedJobs {
    /// The database connection's name, or `None` for the default connection.
    pub connection: Option<String>,
    /// The table, optionally qualified by its schema, as `queue.failed_jobs`.
    pub table: String,
}

impl DatabaseFailedJobs {
    /// Failed jobs in the `failed_jobs` table of the default database connection.
    #[must_use]
    pub fn new() -> Self {
        Self {
            connection: None,
            table: "failed_jobs".into(),
        }
    }

    /// Failed jobs using `DB_QUEUE_FAILED_CONNECTION` and `DB_QUEUE_FAILED_TABLE`, when they're set.
    pub fn from_env(env: &Env) -> Self {
        let failed = Self::new();

        Self {
            connection: env.get("DB_QUEUE_FAILED_CONNECTION").or(failed.connection),
            table: env.get("DB_QUEUE_FAILED_TABLE").unwrap_or(failed.table),
        }
    }

    /// Use a named database connection rather than the default one.
    #[must_use]
    pub fn connection(mut self, name: impl Into<String>) -> Self {
        self.connection = Some(name.into());
        self
    }

    /// Use another table.
    #[must_use]
    pub fn table(mut self, table: impl Into<String>) -> Self {
        self.table = table.into();
        self
    }
}

impl Default for DatabaseFailedJobs {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_environment_chooses_the_default_connection_and_database_settings() {
        let env = Env::from_iter([
            ("QUEUE_CONNECTION", "sync"),
            ("DB_QUEUE_CONNECTION", "jobs"),
            ("DB_QUEUE_TABLE", "queued_jobs"),
            ("DB_QUEUE", "emails"),
            ("DB_QUEUE_FAILED_CONNECTION", "audit"),
            ("DB_QUEUE_FAILED_TABLE", "dead_jobs"),
        ]);
        let queue = Queue::from_env(&env);

        assert_eq!(queue.default, "sync");
        assert_eq!(
            queue.connections["database"],
            ConnectionConfig::Database(DatabaseQueue {
                connection: Some("jobs".into()),
                table: "queued_jobs".into(),
                queue: "emails".into(),
            })
        );
        assert_eq!(
            queue.failed,
            FailedJobs::Database(DatabaseFailedJobs {
                connection: Some("audit".into()),
                table: "dead_jobs".into(),
            })
        );
        assert_eq!(Queue::from_env(&Env::default()), Queue::default());
    }
}
