//! The `database` driver: jobs in a table, through the application's database connections.

use std::time::{Duration, UNIX_EPOCH};

use crate::config::queue::DatabaseQueue;
use crate::db::DatabaseManager;
use crate::error::Result;

/// Add a job to the table, available once `delay` has passed. Times are Unix timestamps in seconds,
/// on the application's clock.
pub(super) async fn push(
    database: &DatabaseManager,
    config: &DatabaseQueue,
    queue: &str,
    payload: String,
    delay: Duration,
) -> Result<()> {
    let connection = config
        .connection
        .as_ref()
        .map_or_else(|| database.connection(), |name| database.named(name))?;
    let now = now();
    // A partial second rounds up, so a job is never available before its delay has passed...
    let delay = delay.as_secs().saturating_add(u64::from(delay.subsec_nanos() > 0));
    let available_at = now.saturating_add(i64::try_from(delay).unwrap_or(i64::MAX));

    crate::db::template::prepare(
        &connection,
        "INSERT INTO {table} ({queue}, {payload}, {attempts}, {failures}, {reserved_at}, {available_at}, {created_at}) \
         VALUES (?, ?, 0, 0, NULL, ?, ?)",
        &[
            ("table", &config.table),
            ("queue", "queue"),
            ("payload", "payload"),
            ("attempts", "attempts"),
            ("failures", "failures"),
            ("reserved_at", "reserved_at"),
            ("available_at", "available_at"),
            ("created_at", "created_at"),
        ],
    )
    .bind(queue)
    .bind(payload)
    .bind(available_at)
    .bind(now)
    .insert()
    .await?;

    Ok(())
}

/// Whether a table name is safe to write into SQL.
pub(super) fn is_valid_table(table: &str) -> bool {
    crate::db::template::is_identifier_path(table)
}

fn now() -> i64 {
    let elapsed = crate::clock::system_now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();

    i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
}
