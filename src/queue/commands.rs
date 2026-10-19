//! The `queue:*` commands: working a connection's queues, and managing failed jobs.

use std::sync::Arc;
use std::time::Duration;

use futures_util::stream::{FuturesUnordered, StreamExt};
use jiff::Timestamp;
use serde_json::Value;
use tokio::time::Instant;

use super::QueueManager;
use super::database::{Failed, FailedJob};
use super::events::JobOutcome;
use super::payload::{Payload, unix_now};
use super::worker::{Processed, Worker};
use crate::console::{Commands, Console, clap, trap_stop};
use crate::container::Inject;
use crate::context::Context;
use crate::{Error, Result};

pub(crate) fn register(commands: &mut Commands) {
    commands
        .add::<Work>()
        .add::<ListFailed>()
        .add::<Retry>()
        .add::<Forget>()
        .add::<Flush>()
        .add::<Clear>();
}

/// The widest a worker's output line is padded to.
const LINE_WIDTH: usize = 100;

/// The longest a worker waits before reserving again after the database fails.
const MAX_ERROR_WAIT: Duration = Duration::from_secs(60);

/// Process queued jobs as they become available.
#[derive(clap::Parser)]
#[command(name = "queue:work")]
struct Work {
    /// The connection to work, instead of the default one.
    connection: Option<String>,
    /// The queues to work, in priority order, as `high,default`, instead of the connection's.
    #[arg(long, value_delimiter = ',')]
    queue: Vec<String>,
    /// How many jobs to run at the same time.
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u16).range(1..))]
    concurrency: u16,
    /// How many seconds to wait before checking again when no job is available.
    #[arg(long, default_value_t = 3)]
    sleep: u64,
    /// Stop after taking this many jobs, once they finish.
    #[arg(long)]
    max_jobs: Option<u64>,
    /// Stop after this many seconds, once running jobs finish.
    #[arg(long)]
    max_time: Option<u64>,
    /// Stop once no job is available.
    #[arg(long)]
    stop_when_empty: bool,
}

#[crate::console::command]
impl Work {
    async fn handle(self, manager: Inject<QueueManager>, console: &mut Console) -> Result<()> {
        let mut stop = trap_stop(&self)?;
        let connection = self
            .connection
            .clone()
            .unwrap_or_else(|| manager.default_connection().to_owned());
        let (worker, queue) = Worker::new(&manager, &connection)?;
        let worker = Arc::new(worker);
        let queues = if self.queue.is_empty() {
            vec![queue]
        } else {
            self.queue.clone()
        };
        console.info(format!(
            "Processing jobs from the `{}` {} on the `{connection}` connection.",
            queues.join("`, `"),
            if queues.len() == 1 { "queue" } else { "queues" },
        ));

        let deadline = self
            .max_time
            .map(|seconds| Instant::now() + Duration::from_secs(seconds));
        let sleep = Duration::from_secs(self.sleep);
        let mut running = FuturesUnordered::new();
        let mut taken = 0_u64;
        let mut error_wait = None;
        loop {
            if *stop.borrow()
                || self.max_jobs.is_some_and(|max| taken >= max)
                || deadline.is_some_and(|deadline| Instant::now() >= deadline)
            {
                break;
            }
            if running.len() >= usize::from(self.concurrency) {
                tokio::select! {
                    biased;
                    Ok(()) = stop.changed() => {}
                    Some(finished) = running.next() => write(finished, console),
                }
                continue;
            }

            let wait = match worker.reserve(&queues).await {
                Ok(Some(job)) => {
                    taken += 1;
                    error_wait = None;
                    let worker = Arc::clone(&worker);
                    running.push(crate::task::spawn(async move { worker.process(job).await }));
                    continue;
                }
                Ok(None) if self.stop_when_empty && running.is_empty() => break,
                Ok(None) => {
                    error_wait = None;
                    (!self.stop_when_empty).then_some(sleep)
                }
                Err(error) if self.stop_when_empty => {
                    while let Some(finished) = running.next().await {
                        write(finished, console);
                    }
                    return Err(error);
                }
                Err(error) => {
                    // Back off while the database is unavailable, rather than reporting every poll...
                    let wait = error_wait.map_or(sleep.max(Duration::from_secs(1)), |wait: Duration| {
                        (wait * 2).min(MAX_ERROR_WAIT)
                    });
                    error_wait = Some(wait);
                    console.error(format!("Couldn't reserve a job, trying again in {wait:?}: {error}"));
                    Context::expect("queue:work").report(error);
                    Some(wait)
                }
            };

            tokio::select! {
                biased;
                Ok(()) = stop.changed() => {}
                Some(finished) = running.next(), if !running.is_empty() => write(finished, console),
                () = tokio::time::sleep(wait.unwrap_or_default()), if wait.is_some() => {}
            }
        }

        match running.len() {
            0 => {}
            1 => console.info("Waiting for 1 running job to finish."),
            running => console.info(format!("Waiting for {running} running jobs to finish.")),
        }
        while let Some(finished) = running.next().await {
            write(finished, console);
        }

        Ok(())
    }
}

/// Print how a job's attempt ended, or report why it couldn't be settled.
fn write(finished: std::result::Result<Result<Processed>, tokio::task::JoinError>, console: &mut Console) {
    match finished.map_err(Error::from).and_then(|processed| processed) {
        Ok(processed) => {
            let time = crate::now().strftime("%Y-%m-%d %H:%M:%S").to_string();
            let label = if console.is_captured() {
                label(processed.outcome).to_owned()
            } else {
                styled(processed.outcome).to_string()
            };
            console.line(format!("{} {label}", line(&time, &processed)));
        }
        Err(error) => {
            console.error(format!("A job couldn't be settled: {error}"));
            Context::expect("queue:work").report(error);
        }
    }
}

/// A worker's line for one attempt, up to its outcome's label: when it finished, the job and how
/// long it took, padded so the label ends the line at [`LINE_WIDTH`].
fn line(time: &str, processed: &Processed) -> String {
    let left = format!("  {time} {}", processed.name);
    let right = duration(processed.duration);
    let label = label(processed.outcome).len();
    let dots = LINE_WIDTH
        .saturating_sub(left.chars().count() + right.chars().count() + label + 3)
        .max(3);

    format!("{left} {} {right}", ".".repeat(dots))
}

fn styled(outcome: JobOutcome) -> ::console::StyledObject<&'static str> {
    let label = ::console::style(label(outcome)).bold();
    match outcome {
        JobOutcome::Succeeded | JobOutcome::Deleted => label.green(),
        JobOutcome::Released | JobOutcome::Retrying => label.yellow(),
        JobOutcome::Failed => label.red(),
    }
}

/// The outcome as the worker prints it.
const fn label(outcome: JobOutcome) -> &'static str {
    match outcome {
        JobOutcome::Succeeded => "DONE",
        JobOutcome::Released => "RELEASED",
        JobOutcome::Deleted => "DELETED",
        JobOutcome::Retrying => "RETRYING",
        JobOutcome::Failed => "FAILED",
    }
}

fn duration(duration: Duration) -> String {
    if duration < Duration::from_secs(1) {
        format!("{:.2}ms", duration.as_secs_f64() * 1000.0)
    } else {
        format!("{:.2}s", duration.as_secs_f64())
    }
}

/// List the jobs that failed for good.
#[derive(clap::Parser)]
#[command(name = "queue:failed")]
struct ListFailed;

#[crate::console::command]
impl ListFailed {
    async fn handle(self, manager: Inject<QueueManager>, console: &mut Console) -> Result<()> {
        let Some(failed) = manager.failed()? else {
            console.warn(NOT_KEPT);
            return Ok(());
        };
        let jobs = failed.all().await?;
        if jobs.is_empty() {
            console.info("No failed jobs.");
            return Ok(());
        }

        console.table(
            ["ID", "Connection", "Queue", "Job", "Failed at"],
            jobs.iter().map(|job| {
                [
                    job.id.to_string(),
                    job.connection.clone(),
                    job.queue.clone(),
                    job_name(job),
                    failed_at(job),
                ]
            }),
        );
        Ok(())
    }
}

/// Push failed jobs back onto their queues, to run again with all their tries.
#[derive(clap::Parser)]
#[command(name = "queue:retry")]
struct Retry {
    /// The failed jobs' IDs, or `all`.
    #[arg(required = true)]
    ids: Vec<String>,
}

#[crate::console::command]
impl Retry {
    async fn handle(self, manager: Inject<QueueManager>, console: &mut Console) -> Result<u8> {
        let Some(failed) = manager.failed()? else {
            console.warn(NOT_KEPT);
            return Ok(1);
        };
        let jobs = if self.ids.iter().any(|id| id == "all") {
            failed.all().await?.into_iter().rev().map(Ok).collect()
        } else {
            let mut jobs = Vec::new();
            for id in &self.ids {
                jobs.push(match id.parse() {
                    Ok(parsed) => failed.find(parsed).await?.ok_or_else(|| id.clone()),
                    Err(_) => Err(id.clone()),
                });
            }
            jobs
        };

        let mut failing = false;
        for job in jobs {
            let job = match job {
                Ok(job) => job,
                Err(id) => {
                    console.error(format!("No failed job has the ID `{id}`."));
                    failing = true;
                    continue;
                }
            };
            match retry(&manager, &failed, &job).await {
                Ok(()) => console.info(format!(
                    "Pushed failed job `{}` back onto the `{}` queue.",
                    job.id, job.queue
                )),
                Err(error) => {
                    console.error(format!("Failed job `{}` couldn't be retried: {error}", job.id));
                    failing = true;
                }
            }
        }

        Ok(u8::from(failing))
    }
}

/// Push a failed job back onto its queue, then remove it from the failed jobs.
async fn retry(manager: &QueueManager, failed: &Failed, job: &FailedJob) -> Result<()> {
    let mut payload = Payload::decode(&job.payload)?;
    // A retried job is dispatched again, so its `retry_for` starts over...
    payload.dispatched_at = unix_now();
    manager
        .push(&job.connection, &job.queue, &payload, Duration::ZERO)
        .await?;

    failed.forget(job.id).await?;

    Ok(())
}

/// Delete a failed job.
#[derive(clap::Parser)]
#[command(name = "queue:forget")]
struct Forget {
    /// The failed job's ID.
    id: String,
}

#[crate::console::command]
impl Forget {
    async fn handle(self, manager: Inject<QueueManager>, console: &mut Console) -> Result<u8> {
        let Some(failed) = manager.failed()? else {
            console.warn(NOT_KEPT);
            return Ok(1);
        };
        let forgotten = match self.id.parse() {
            Ok(id) => failed.forget(id).await?,
            Err(_) => false,
        };
        if !forgotten {
            console.error(format!("No failed job has the ID `{}`.", self.id));
            return Ok(1);
        }

        console.info(format!("Deleted failed job `{}`.", self.id));
        Ok(0)
    }
}

/// Delete every failed job, or those older than a number of hours.
#[derive(clap::Parser)]
#[command(name = "queue:flush")]
struct Flush {
    /// Only delete jobs that failed more than this many hours ago.
    #[arg(long)]
    hours: Option<u32>,
}

#[crate::console::command]
impl Flush {
    async fn handle(self, manager: Inject<QueueManager>, console: &mut Console) -> Result<()> {
        let Some(failed) = manager.failed()? else {
            console.warn(NOT_KEPT);
            return Ok(());
        };
        let before = self
            .hours
            .map(|hours| unix_now().saturating_sub(i64::from(hours) * 3600));
        let deleted = failed.flush(before).await?;

        console.info(match deleted {
            1 => "Deleted 1 failed job.".to_owned(),
            deleted => format!("Deleted {deleted} failed jobs."),
        });
        Ok(())
    }
}

/// Delete every job waiting on a queue.
#[derive(clap::Parser)]
#[command(name = "queue:clear")]
struct Clear {
    /// The connection to clear, instead of the default one.
    connection: Option<String>,
    /// The queue to clear, instead of the connection's.
    #[arg(long)]
    queue: Option<String>,
}

#[crate::console::command]
impl Clear {
    async fn handle(self, manager: Inject<QueueManager>, console: &mut Console) -> Result<()> {
        let connection = self
            .connection
            .unwrap_or_else(|| manager.default_connection().to_owned());
        let (jobs, queue) = manager.jobs(&connection)?;
        let queue = self.queue.unwrap_or(queue);
        let deleted = jobs.clear(&queue).await?;

        console.info(format!(
            "Cleared {deleted} {} from the `{queue}` queue on the `{connection}` connection.",
            if deleted == 1 { "job" } else { "jobs" }
        ));
        Ok(())
    }
}

const NOT_KEPT: &str = "Failed jobs aren't kept, since `config.queue.failed` is `FailedJobs::Null`.";

fn job_name(job: &FailedJob) -> String {
    serde_json::from_str::<Value>(&job.payload)
        .ok()
        .and_then(|payload| Some(payload.get("job")?.as_str()?.to_owned()))
        .unwrap_or_default()
}

fn failed_at(job: &FailedJob) -> String {
    Timestamp::from_second(job.failed_at).map_or_else(
        |_| job.failed_at.to_string(),
        |time| {
            time.to_zoned(crate::now().time_zone().clone())
                .strftime("%Y-%m-%d %H:%M:%S")
                .to_string()
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_lines_pad_between_the_job_and_its_outcome() {
        let processed = Processed {
            name: "app::jobs::ProcessPodcast".into(),
            outcome: JobOutcome::Retrying,
            duration: Duration::from_micros(12_345),
        };
        let line = format!("{} RETRYING", line("2026-10-19 14:00:01", &processed));

        assert!(
            line.starts_with("  2026-10-19 14:00:01 app::jobs::ProcessPodcast ...."),
            "{line}"
        );
        assert!(line.ends_with("... 12.35ms RETRYING"), "{line}");
        assert_eq!(line.chars().count(), LINE_WIDTH);
    }
}
