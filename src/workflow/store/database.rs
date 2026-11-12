use std::sync::Arc;
use std::time::Duration;

use jiff::Timestamp;

use super::{Claim, Entry, EntryStatus, Filter, Kind, NewRun, Outcome, RunRecord, Store};
use crate::Result;
use crate::config::workflow::DatabaseStore as DatabaseStoreConfig;
use crate::db::{AnyConnection, Builder, DatabaseManager, col, values};
use crate::workflow::{RunId, Status};

/// How many runs one prune statement deletes, within every database's limit on placeholders.
const CHUNK: usize = 200;

/// How many times a resume tries to number its value while other resumes for the token take
/// the number it read.
const RESUME_TRIES: usize = 10;

const RUN_COLUMNS: [&str; 12] = [
    "id",
    "workflow",
    "input",
    "context",
    "connection",
    "queue",
    "status",
    "output",
    "error",
    "wake_at",
    "created_at",
    "finished_at",
];

type RunRow = (
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<i64>,
    i64,
    Option<i64>,
);

type EntryRow = (
    String,
    String,
    String,
    i64,
    Option<String>,
    Option<String>,
    Option<i64>,
    i64,
    Option<i64>,
);

/// Keeps runs in four database tables. Times are Unix milliseconds.
///
/// A row of the waits table means the run remembers the token. Its `number` is the value the run
/// waits for now, or NULL when it doesn't wait, and `resumed_at` is set once a resume has given
/// that value. The resumes table numbers each token's values, and the primary key on the token
/// and number keeps two resumes from taking one number.
///
/// Every statement commits by itself. `wait` and `resume` depend on that: each writes its own row
/// and then reads the other's, so at least one of them sees the other.
pub(crate) struct DatabaseStore {
    database: Arc<DatabaseManager>,
    connection: Option<String>,
    runs_table: String,
    steps_table: String,
    waits_table: String,
    resumes_table: String,
}

impl DatabaseStore {
    pub(crate) fn new(database: Arc<DatabaseManager>, config: &DatabaseStoreConfig) -> Result<Self> {
        for table in [
            &config.runs_table,
            &config.steps_table,
            &config.waits_table,
            &config.resumes_table,
        ] {
            if !crate::db::identifier::is_identifier_path(table) {
                return Err(crate::abort_with(
                    500,
                    format!(
                        "the workflow table `{table}` must be letters, digits and underscores, optionally schema-qualified"
                    ),
                ));
            }
        }

        Ok(Self {
            database,
            connection: config.connection.clone(),
            runs_table: config.runs_table.clone(),
            steps_table: config.steps_table.clone(),
            waits_table: config.waits_table.clone(),
            resumes_table: config.resumes_table.clone(),
        })
    }

    fn connection(&self) -> Result<AnyConnection> {
        self.connection.as_ref().map_or_else(
            || self.database.default_connection(),
            |name| self.database.connection(name),
        )
    }

    fn runs(&self) -> Result<Builder> {
        Ok(self.connection()?.table(self.runs_table.as_str()))
    }

    fn run(&self, id: &str) -> Result<Builder> {
        Ok(self.runs()?.filter(col("id").eq(id)))
    }

    fn running(&self, id: &str) -> Result<Builder> {
        Ok(self.run(id)?.filter(col("status").eq(Status::Running.as_str())))
    }

    fn steps(&self) -> Result<Builder> {
        Ok(self.connection()?.table(self.steps_table.as_str()))
    }

    fn waits(&self) -> Result<Builder> {
        Ok(self.connection()?.table(self.waits_table.as_str()))
    }

    fn wait_row(&self, token: &str, run: &str) -> Result<Builder> {
        Ok(self.waits()?.filter(col("token").eq(token) & col("run_id").eq(run)))
    }

    fn resumes(&self) -> Result<Builder> {
        Ok(self.connection()?.table(self.resumes_table.as_str()))
    }

    fn values(&self, token: &str) -> Result<Builder> {
        Ok(self.resumes()?.filter(col("token").eq(token)))
    }

    /// The tokens some run remembers, as a subquery.
    fn remembered(&self) -> Result<Builder> {
        Ok(self.waits()?.select(["token"]))
    }

    /// Forget the tokens the runs waited for, with the values of those no other run remembers.
    async fn forget(&self, ids: &[String]) -> Result<()> {
        let tokens: Vec<String> = self
            .waits()?
            .filter(col("run_id").is_in(ids))
            .use_write_connection()
            .pluck("token")
            .await?;
        self.waits()?.filter(col("run_id").is_in(ids)).delete().await?;
        for tokens in tokens.chunks(CHUNK) {
            self.resumes()?
                .filter(col("token").is_in(tokens) & !col("token").is_in(self.remembered()?))
                .delete()
                .await?;
        }

        Ok(())
    }

    async fn select(&self, runs: Builder) -> Result<Vec<RunRecord>> {
        let rows: Vec<RunRow> = runs.select(RUN_COLUMNS).use_write_connection().get().await?;

        rows.into_iter().map(run_record).collect()
    }
}

impl Store for DatabaseStore {
    async fn create(&self, run: NewRun) -> Result<()> {
        let run = RunRecord::new(run);
        self.runs()?
            .insert(values! {
                id: run.id.to_string(),
                workflow: run.workflow,
                input: run.input,
                context: run.context,
                connection: run.connection,
                queue: run.queue,
                status: run.status.as_str(),
                wake_at: run.wake_at.map(Timestamp::as_millisecond),
                created_at: run.created_at.as_millisecond(),
            })
            .await?;

        Ok(())
    }

    async fn claim(&self, id: RunId, lease: Duration) -> Result<Claim> {
        let key = id.to_string();
        let now = system_now();
        let unfinished = [Status::Pending, Status::Waiting, Status::Running].map(Status::as_str);
        let claimed = self
            .run(&key)?
            .filter(col("status").is_in(unfinished) & (col("leased_until").is_null() | col("leased_until").le(now)))
            .update(values! { status: Status::Running.as_str(), leased_until: after(now, lease) })
            .await?;
        if claimed == 0 {
            let status: Option<String> = self.run(&key)?.use_write_connection().value("status").await?;
            let ended = status
                .as_deref()
                .and_then(Status::from_name)
                .is_none_or(Status::has_ended);

            return Ok(if ended { Claim::Ended } else { Claim::Held });
        }

        let Some(run) = self.find(id).await? else {
            return Ok(Claim::Ended);
        };

        Ok(Claim::Claimed(Box::new(run), self.entries(id).await?))
    }

    async fn record(&self, id: RunId, entry: Entry) -> Result<bool> {
        let key = id.to_string();
        if !self.running(&key)?.use_write_connection().exists().await? {
            return Ok(false);
        }

        self.steps()?
            .upsert(
                values! {
                    run_id: key.as_str(),
                    kind: entry.kind.as_str(),
                    name: entry.name,
                    status: entry.status.as_str(),
                    tries: i64::from(entry.tries),
                    output: entry.output,
                    error: entry.error,
                    wake_at: entry.wake_at.map(Timestamp::as_millisecond),
                    started_at: entry.started_at.as_millisecond(),
                    finished_at: entry.finished_at.map(Timestamp::as_millisecond),
                },
                ["run_id", "kind", "name"],
                ["status", "tries", "output", "error", "wake_at", "finished_at"],
            )
            .await?;

        Ok(true)
    }

    async fn wait(&self, id: RunId, token: &str, number: u32) -> Result<Option<String>> {
        let key = id.to_string();
        self.waits()?
            .upsert(
                values! {
                    token: token,
                    run_id: key.as_str(),
                    number: i64::from(number),
                    resumed_at: None::<i64>,
                },
                ["token", "run_id"],
                ["number", "resumed_at"],
            )
            .await?;

        let value: Option<String> = self
            .values(token)?
            .order_by("number")
            .offset(u64::from(number.saturating_sub(1)))
            .use_write_connection()
            .value("value")
            .await?;
        if value.is_some() {
            self.stop_waiting(id, token).await?;
        }

        Ok(value)
    }

    async fn stop_waiting(&self, id: RunId, token: &str) -> Result<()> {
        self.wait_row(token, &id.to_string())?
            .update(values! { number: None::<i64>, resumed_at: None::<i64> })
            .await?;

        Ok(())
    }

    async fn resume(&self, token: &str, value: String) -> Result<Vec<RunId>> {
        let mut numbered = false;
        for _ in 0..RESUME_TRIES {
            let last: Option<i64> = self.values(token)?.use_write_connection().max("number").await?;
            let row = values! {
                token: token,
                number: last.unwrap_or(0) + 1,
                value: value.as_str(),
                created_at: system_now(),
            };
            if self.resumes()?.insert_or_ignore(row).await? == 1 {
                numbered = true;
                break;
            }
        }
        if !numbered {
            return Err(crate::abort_with(
                500,
                format!("the workflow token `{token}` got too many resumes at once to number its value"),
            ));
        }

        let arrived = i64::try_from(self.values(token)?.use_write_connection().count().await?).unwrap_or(i64::MAX);
        let answered = col("token").eq(token) & !col("number").is_null() & col("number").le(arrived);
        self.waits()?
            .filter(answered.clone())
            .update(values! { resumed_at: system_now() })
            .await?;
        let runs: Vec<String> = self
            .waits()?
            .filter(answered)
            .use_write_connection()
            .pluck("run_id")
            .await?;

        runs.iter().map(|run| run_id(run)).collect()
    }

    async fn renew(&self, id: RunId, lease: Duration) -> Result<bool> {
        let renewed = self
            .running(&id.to_string())?
            .update(values! { leased_until: after(system_now(), lease) })
            .await?;

        Ok(renewed > 0)
    }

    async fn release(&self, id: RunId, outcome: Outcome, now: Timestamp) -> Result<bool> {
        let key = id.to_string();
        let now = now.as_millisecond();
        let (completed, failed) = (
            matches!(outcome, Outcome::Completed { .. }),
            matches!(outcome, Outcome::Failed { .. }),
        );
        let released = match outcome {
            Outcome::Waiting { wake_at } => {
                self.running(&key)?
                    .update(values! {
                        status: Status::Waiting.as_str(),
                        wake_at: wake_at.map(Timestamp::as_millisecond),
                        leased_until: None::<i64>,
                    })
                    .await?
            }
            Outcome::Completed { output } => {
                self.running(&key)?
                    .update(values! {
                        status: Status::Completed.as_str(),
                        output: output,
                        wake_at: None::<i64>,
                        finished_at: now,
                        leased_until: None::<i64>,
                    })
                    .await?
            }
            Outcome::Failed { error } => {
                self.running(&key)?
                    .update(values! {
                        status: Status::Failed.as_str(),
                        error: error,
                        wake_at: None::<i64>,
                        finished_at: now,
                        leased_until: None::<i64>,
                    })
                    .await?
            }
        };
        if released == 0 {
            return Ok(false);
        }

        if completed {
            self.forget(&[key]).await?;
        } else if failed {
            self.waits()?
                .filter(col("run_id").eq(key))
                .update(values! { number: None::<i64>, resumed_at: None::<i64> })
                .await?;
        }

        Ok(true)
    }

    async fn find(&self, id: RunId) -> Result<Option<RunRecord>> {
        Ok(self.select(self.run(&id.to_string())?).await?.pop())
    }

    async fn entries(&self, id: RunId) -> Result<Vec<Entry>> {
        let rows: Vec<EntryRow> = self
            .steps()?
            .filter(col("run_id").eq(id.to_string()))
            .select([
                "kind",
                "name",
                "status",
                "tries",
                "output",
                "error",
                "wake_at",
                "started_at",
                "finished_at",
            ])
            .order_by("id")
            .use_write_connection()
            .get()
            .await?;

        rows.into_iter().map(|row| entry(id, row)).collect()
    }

    async fn list(&self, filter: Filter) -> Result<Vec<RunRecord>> {
        let mut runs = self.runs()?;
        if let Some(status) = filter.status {
            runs = runs.filter(col("status").eq(status.as_str()));
        }
        if let Some(workflow) = filter.workflow {
            runs = runs.filter(col("workflow").eq(workflow));
        }

        self.select(runs.order_by(col("id").desc()).limit(filter.limit as u64))
            .await
    }

    async fn cancel(&self, id: RunId, now: Timestamp) -> Result<bool> {
        let key = id.to_string();
        let unfinished = [Status::Pending, Status::Waiting, Status::Running].map(Status::as_str);
        let cancelled = self
            .run(&key)?
            .filter(col("status").is_in(unfinished))
            .update(values! {
                status: Status::Cancelled.as_str(),
                wake_at: None::<i64>,
                finished_at: now.as_millisecond(),
                leased_until: None::<i64>,
            })
            .await?;
        if cancelled == 0 {
            return Ok(false);
        }
        self.forget(&[key]).await?;

        Ok(true)
    }

    async fn retry(&self, id: RunId, now: Timestamp) -> Result<bool> {
        let key = id.to_string();
        let retried = self
            .run(&key)?
            .filter(col("status").eq(Status::Failed.as_str()))
            .update(values! {
                status: Status::Pending.as_str(),
                error: None::<String>,
                wake_at: now.as_millisecond(),
                finished_at: None::<i64>,
            })
            .await?;
        if retried == 0 {
            return Ok(false);
        }
        self.steps()?
            .filter(col("run_id").eq(key) & col("status").eq(EntryStatus::Failed.as_str()))
            .delete()
            .await?;

        Ok(true)
    }

    async fn overdue(&self, now: Timestamp) -> Result<Vec<RunRecord>> {
        let waiting = [Status::Pending, Status::Waiting].map(Status::as_str);
        let due = col("status").is_in(waiting) & col("wake_at").le(now.as_millisecond());
        let abandoned = col("status").eq(Status::Running.as_str())
            & (col("leased_until").is_null() | col("leased_until").le(system_now()));
        let resumed: Vec<String> = self
            .waits()?
            .filter(!col("number").is_null() & !col("resumed_at").is_null())
            .use_write_connection()
            .pluck("run_id")
            .await?;
        let mut overdue = due | abandoned;
        if !resumed.is_empty() {
            overdue |= col("status").eq(Status::Waiting.as_str()) & col("id").is_in(&resumed);
        }

        self.select(self.runs()?.filter(overdue).order_by("id")).await
    }

    async fn prune(&self, before: Timestamp) -> Result<u64> {
        let before = before.as_millisecond();
        let mut deleted = 0;
        loop {
            let ids: Vec<String> = self
                .runs()?
                .filter(!col("finished_at").is_null() & col("finished_at").lt(before))
                .order_by("id")
                .limit(CHUNK as u64)
                .use_write_connection()
                .pluck("id")
                .await?;
            if ids.is_empty() {
                return Ok(deleted);
            }

            self.steps()?.filter(col("run_id").is_in(&ids)).delete().await?;
            self.forget(&ids).await?;
            deleted += self.runs()?.filter(col("id").is_in(&ids)).delete().await?;
        }
    }

    async fn prune_resumes(&self, before: Timestamp) -> Result<u64> {
        self.resumes()?
            .filter(col("created_at").lt(before.as_millisecond()) & !col("token").is_in(self.remembered()?))
            .delete()
            .await
    }
}

/// The time on the system's clock, which leases use, in Unix milliseconds.
fn system_now() -> i64 {
    Timestamp::now().as_millisecond()
}

fn after(now: i64, lease: Duration) -> i64 {
    now.saturating_add(i64::try_from(lease.as_millis()).unwrap_or(i64::MAX))
}

fn run_id(id: &str) -> Result<RunId> {
    id.parse()
        .map_err(|error| crate::abort_with(500, format!("the workflow run ID `{id}` is invalid: {error}")))
}

fn time(run: impl std::fmt::Display, milliseconds: i64) -> Result<Timestamp> {
    Timestamp::from_millisecond(milliseconds)
        .map_err(|error| crate::abort_with(500, format!("the workflow run `{run}` has an invalid time: {error}")))
}

fn run_record(
    (id, workflow, input, context, connection, queue, status, output, error, wake_at, created_at, finished_at): RunRow,
) -> Result<RunRecord> {
    let status = Status::from_name(&status)
        .ok_or_else(|| crate::abort_with(500, format!("the workflow run `{id}` has an invalid status `{status}`")))?;

    Ok(RunRecord {
        status,
        output,
        error,
        wake_at: wake_at.map(|at| time(&id, at)).transpose()?,
        created_at: time(&id, created_at)?,
        finished_at: finished_at.map(|at| time(&id, at)).transpose()?,
        id: run_id(&id)?,
        workflow,
        input,
        context,
        connection,
        queue,
    })
}

fn entry(
    run: RunId,
    (kind, name, status, tries, output, error, wake_at, started_at, finished_at): EntryRow,
) -> Result<Entry> {
    let invalid = |what: &str, value: &str| {
        crate::abort_with(
            500,
            format!("the workflow run `{run}` has an entry with an invalid {what} `{value}`"),
        )
    };

    Ok(Entry {
        kind: Kind::from_name(&kind).ok_or_else(|| invalid("kind", &kind))?,
        status: EntryStatus::from_name(&status).ok_or_else(|| invalid("status", &status))?,
        tries: u32::try_from(tries).unwrap_or(0),
        output,
        error,
        wake_at: wake_at.map(|at| time(run, at)).transpose()?,
        started_at: time(run, started_at)?,
        finished_at: finished_at.map(|at| time(run, at)).transpose()?,
        name,
    })
}
