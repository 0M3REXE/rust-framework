//! The `database` driver: jobs in a table, and failed jobs in another, through the application's
//! database connections.

use std::sync::Arc;
use std::time::Duration;

use super::payload::unix_now;
use super::{Driver, JobId, LEASE, ReservedJob};
use crate::config::queue::{DatabaseFailedJobs, DatabaseQueue};
use crate::db::{AnyConnection, AnyQuery, AnyRow, DatabaseManager};
use crate::error::Result;

/// How long a reservation lasts without being renewed, in seconds.
const LEASE_SECONDS: i64 = LEASE.as_secs().cast_signed();

/// How many available jobs a worker considers at once, so concurrent workers rarely race for one.
const CANDIDATES: i64 = 5;

/// A connection's jobs table: the `database` driver.
pub(crate) struct Jobs {
    database: Arc<DatabaseManager>,
    connection: Option<String>,
    table: String,
}

impl Jobs {
    pub(crate) fn new(database: Arc<DatabaseManager>, config: &DatabaseQueue) -> Self {
        Self {
            database,
            connection: config.connection.clone(),
            table: config.table.clone(),
        }
    }

    /// The database connection, resolved for each operation so a scoped default connection applies.
    fn connection(&self) -> Result<AnyConnection> {
        connection(&self.database, self.connection.as_deref())
    }
}

impl Driver for Jobs {
    type Job = Reserved;

    /// Add a job, available once `delay` has passed.
    async fn push(&self, queue: &str, payload: String, delay: Duration) -> Result<()> {
        let now = unix_now();

        Table::new(self.connection()?, &self.table)
            .query(
                "INSERT INTO {table} ({queue}, {payload}, {attempts}, {failures}, {reserved_at}, {available_at}, {created_at}) \
                 VALUES (?, ?, 0, 0, NULL, ?, ?)",
            )
            .bind(queue)
            .bind(payload)
            .bind(now.saturating_add(seconds(delay)))
            .bind(now)
            .insert()
            .await?;

        Ok(())
    }

    async fn reserve(&self, queues: &[String]) -> Result<Option<Reserved>> {
        let table = Table::new(self.connection()?, &self.table);
        for queue in queues {
            if let Some(job) = table.reserve(queue).await? {
                return Ok(Some(job));
            }
        }

        Ok(None)
    }

    /// Delete every job on `queue`, returning how many there were.
    async fn clear(&self, queue: &str) -> Result<u64> {
        Table::new(self.connection()?, &self.table)
            .query("DELETE FROM {table} WHERE {queue} = ?")
            .bind(queue)
            .delete()
            .await
    }
}

/// The jobs table on one database connection.
#[derive(Clone)]
struct Table {
    connection: AnyConnection,
    table: Arc<str>,
}

impl Table {
    fn new(connection: AnyConnection, table: &str) -> Self {
        Self {
            connection,
            table: table.into(),
        }
    }

    /// Prepare SQL written with the `{table}` and its columns, and `?` placeholders.
    fn query(&self, template: &str) -> AnyQuery<'static> {
        crate::db::template::prepare(
            &self.connection,
            template,
            &[
                ("table", &*self.table),
                ("id", "id"),
                ("queue", "queue"),
                ("payload", "payload"),
                ("attempts", "attempts"),
                ("failures", "failures"),
                ("reserved_at", "reserved_at"),
                ("available_at", "available_at"),
                ("created_at", "created_at"),
            ],
        )
    }

    /// Reserve the oldest job on `queue` that's available, or whose reservation has lapsed.
    ///
    /// A reservation is claimed with a conditional update on the job's attempt count, so two
    /// workers that pick the same job can't both claim it, on any database.
    async fn reserve(&self, queue: &str) -> Result<Option<Reserved>> {
        loop {
            let now = unix_now();
            let candidates = self
                .query(
                    "SELECT {id}, {attempts}, {failures} FROM {table} \
                     WHERE {queue} = ? AND (({reserved_at} IS NULL AND {available_at} <= ?) OR {reserved_at} <= ?) \
                     ORDER BY {id} LIMIT ?",
                )
                .bind(queue)
                .bind(now)
                .bind(now - LEASE_SECONDS)
                .bind(CANDIDATES)
                .use_write_connection()
                .select()
                .await?;
            if candidates.is_empty() {
                return Ok(None);
            }

            for candidate in &candidates {
                let (id, attempts, failures) = (int(candidate, 0)?, int(candidate, 1)?, int(candidate, 2)?);
                if let Some(reserved) = self.claim(id, attempts, failures, now).await? {
                    return Ok(Some(reserved));
                }
            }
        }
    }

    /// Claim one candidate, unless another worker got to it first.
    async fn claim(&self, id: i64, attempts: i64, failures: i64, now: i64) -> Result<Option<Reserved>> {
        // MySQL assigns columns left to right, so failures reads the previous reservation first...
        let claimed = self
            .query(
                "UPDATE {table} SET \
                 {failures} = {failures} + CASE WHEN {reserved_at} IS NULL THEN 0 ELSE 1 END, \
                 {attempts} = {attempts} + 1, {reserved_at} = ? \
                 WHERE {id} = ? AND {attempts} = ? \
                 AND (({reserved_at} IS NULL AND {available_at} <= ?) OR {reserved_at} <= ?)",
            )
            .bind(now)
            .bind(id)
            .bind(attempts)
            .bind(now)
            .bind(now - LEASE_SECONDS)
            .update()
            .await?;
        if claimed == 0 {
            return Ok(None);
        }

        let row = self
            .query("SELECT {queue}, {payload}, {failures} FROM {table} WHERE {id} = ? AND {attempts} = ?")
            .bind(id)
            .bind(attempts + 1)
            .use_write_connection()
            .select_one()
            .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let claimed_failures = int(&row, 2)?;

        Ok(Some(Reserved {
            table: self.clone(),
            id,
            queue: row.try_get(0_usize)?,
            payload: row.try_get(1_usize)?,
            attempts: count(attempts + 1),
            failures: count(claimed_failures),
            abandoned: claimed_failures > failures,
        }))
    }
}

/// A job a worker has reserved: the row as it was once the reservation was made.
///
/// Its attempt count identifies the reservation, since another worker taking the job over
/// increments it, so each update and delete matches on it.
pub(crate) struct Reserved {
    table: Table,
    id: i64,
    queue: String,
    payload: String,
    attempts: u32,
    failures: u32,
    abandoned: bool,
}

impl ReservedJob for Reserved {
    fn queue(&self) -> &str {
        &self.queue
    }

    fn payload(&self) -> &str {
        &self.payload
    }

    fn attempts(&self) -> u32 {
        self.attempts
    }

    fn failures(&self) -> u32 {
        self.failures
    }

    fn abandoned(&self) -> bool {
        self.abandoned
    }

    async fn renew(&self) -> Result<bool> {
        let renewed = self
            .table
            .query("UPDATE {table} SET {reserved_at} = ? WHERE {id} = ? AND {attempts} = ?")
            .bind(unix_now())
            .bind(self.id)
            .bind(i64::from(self.attempts))
            .update()
            .await?;

        Ok(renewed > 0)
    }

    async fn delete(&self) -> Result<bool> {
        let deleted = self
            .table
            .query("DELETE FROM {table} WHERE {id} = ? AND {attempts} = ?")
            .bind(self.id)
            .bind(i64::from(self.attempts))
            .delete()
            .await?;

        Ok(deleted > 0)
    }

    /// Update the row in place, so the job keeps its place in the table.
    async fn release(&self, delay: Duration, failures: u32) -> Result<bool> {
        let released = self
            .table
            .query(
                "UPDATE {table} SET {reserved_at} = NULL, {available_at} = ?, {failures} = ? \
                 WHERE {id} = ? AND {attempts} = ?",
            )
            .bind(unix_now().saturating_add(seconds(delay)))
            .bind(i64::from(failures))
            .bind(self.id)
            .bind(i64::from(self.attempts))
            .update()
            .await?;

        Ok(released > 0)
    }
}

/// A job that failed for good, as the failed jobs table keeps it.
#[derive(Debug)]
pub(crate) struct FailedJob {
    pub(crate) id: JobId,
    pub(crate) connection: String,
    pub(crate) queue: String,
    pub(crate) payload: String,
    pub(crate) error: String,
    /// When the job failed, as a Unix timestamp in seconds.
    pub(crate) failed_at: i64,
}

/// The failed jobs table.
pub(crate) struct Failed {
    connection: AnyConnection,
    table: String,
}

impl Failed {
    pub(crate) fn new(database: &DatabaseManager, config: &DatabaseFailedJobs) -> Result<Self> {
        Ok(Self {
            connection: connection(database, config.connection.as_deref())?,
            table: config.table.clone(),
        })
    }

    fn query(&self, template: &str) -> AnyQuery<'static> {
        crate::db::template::prepare(
            &self.connection,
            template,
            &[
                ("table", &*self.table),
                ("id", "id"),
                ("job_id", "job_id"),
                ("connection", "connection"),
                ("queue", "queue"),
                ("payload", "payload"),
                ("error", "error"),
                ("failed_at", "failed_at"),
            ],
        )
    }

    const COLUMNS: &str = "{job_id}, {connection}, {queue}, {payload}, {error}, {failed_at}";

    /// Keep a job that failed for good, replacing an earlier failure of the same job.
    pub(crate) async fn record(&self, job: &FailedJob) -> Result<()> {
        self.forget(job.id).await?;
        self.query(&format!(
            "INSERT INTO {{table}} ({}) VALUES (?, ?, ?, ?, ?, ?)",
            Self::COLUMNS
        ))
        .bind(job.id.to_string())
        .bind(job.connection.as_str())
        .bind(job.queue.as_str())
        .bind(job.payload.as_str())
        .bind(job.error.as_str())
        .bind(job.failed_at)
        .insert()
        .await?;

        Ok(())
    }

    /// Every failed job, the most recent first.
    pub(crate) async fn all(&self) -> Result<Vec<FailedJob>> {
        let rows = self
            .query(&format!("SELECT {} FROM {{table}} ORDER BY {{id}} DESC", Self::COLUMNS))
            .select()
            .await?;

        rows.iter().map(failed_job).collect()
    }

    /// The failed job with this ID.
    pub(crate) async fn find(&self, id: JobId) -> Result<Option<FailedJob>> {
        let row = self
            .query(&format!("SELECT {} FROM {{table}} WHERE {{job_id}} = ?", Self::COLUMNS))
            .bind(id.to_string())
            .use_write_connection()
            .select_one()
            .await?;

        row.as_ref().map(failed_job).transpose()
    }

    /// Delete a failed job, returning whether it was there.
    pub(crate) async fn forget(&self, id: JobId) -> Result<bool> {
        let deleted = self
            .query("DELETE FROM {table} WHERE {job_id} = ?")
            .bind(id.to_string())
            .delete()
            .await?;

        Ok(deleted > 0)
    }

    /// Delete the failed jobs that failed before `before`, or all of them, returning how many.
    pub(crate) async fn flush(&self, before: Option<i64>) -> Result<u64> {
        match before {
            Some(before) => {
                self.query("DELETE FROM {table} WHERE {failed_at} < ?")
                    .bind(before)
                    .delete()
                    .await
            }
            None => self.query("DELETE FROM {table}").delete().await,
        }
    }
}

fn failed_job(row: &AnyRow) -> Result<FailedJob> {
    let id: String = row.try_get(0_usize)?;

    Ok(FailedJob {
        id: id
            .parse()
            .map_err(|error| crate::Error::msg(500, format!("The failed job ID [{id}] isn't a job ID: {error}")))?,
        connection: row.try_get(1_usize)?,
        queue: row.try_get(2_usize)?,
        payload: row.try_get(3_usize)?,
        error: row.try_get(4_usize)?,
        failed_at: int(row, 5)?,
    })
}

fn connection(database: &DatabaseManager, name: Option<&str>) -> Result<AnyConnection> {
    name.map_or_else(|| database.connection(), |name| database.named(name))
}

/// Whether a table name is safe to write into SQL.
pub(super) fn is_valid_table(table: &str) -> bool {
    crate::db::template::is_identifier_path(table)
}

/// Read a `BIGINT` or `INTEGER` column.
fn int(row: &AnyRow, index: usize) -> Result<i64> {
    row.try_get::<i64>(index)
}

/// A count read from the table, clamped into a `u32`.
fn count(value: i64) -> u32 {
    u32::try_from(value.max(0)).unwrap_or(u32::MAX)
}

/// Whole seconds, with a partial second rounding up so a job is never available early.
fn seconds(delay: Duration) -> i64 {
    let seconds = delay.as_secs().saturating_add(u64::from(delay.subsec_nanos() > 0));

    i64::try_from(seconds).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delays_round_partial_seconds_up() {
        assert_eq!(seconds(Duration::ZERO), 0);
        assert_eq!(seconds(Duration::from_millis(1)), 1);
        assert_eq!(seconds(Duration::from_secs(90)), 90);
        assert_eq!(seconds(Duration::from_millis(90_500)), 91);
    }
}
