use comfy_table::Cell;
use jiff::{SignedDuration, Timestamp};

use super::advance::{self, now};
use super::store::{Entry, Filter, RunRecord};
use super::{Manager, RunId, Status};
use crate::Result;
use crate::console::{Commands, Console, clap};
use crate::context::Context;

pub(crate) fn register(commands: &mut Commands) {
    commands
        .add::<List>()
        .add::<Show>()
        .add::<Retry>()
        .add::<Cancel>()
        .add::<Recover>()
        .add::<Prune>();
}

fn store() -> Result<std::sync::Arc<dyn super::store::ErasedStore>> {
    Manager::of(Context::expect("a workflow command").services()).store()
}

fn parse(id: &str) -> Result<RunId> {
    id.parse()
        .map_err(|_| crate::abort_with(500, format!("`{id}` isn't a workflow run ID")))
}

fn time(time: Timestamp) -> String {
    time.strftime("%Y-%m-%d %H:%M:%S").to_string()
}

/// List workflow runs, newest first.
#[derive(clap::Parser)]
#[command(name = "workflow:list")]
struct List {
    /// Only runs with this status: pending, running, waiting, completed, failed or cancelled.
    #[arg(long, value_name = "STATUS", value_parser = parse_status)]
    status: Option<Status>,
    /// Only runs of the workflow with this registered name.
    #[arg(long, value_name = "NAME")]
    name: Option<String>,
    /// List at most this many runs.
    #[arg(long, default_value_t = 50, value_name = "COUNT")]
    limit: usize,
}

fn parse_status(status: &str) -> Result<Status, String> {
    Status::from_name(status)
        .ok_or_else(|| "expected pending, running, waiting, completed, failed or cancelled".to_owned())
}

#[crate::console::command]
impl List {
    async fn handle(self, console: &mut Console) -> Result<()> {
        let runs = store()?
            .list(Filter {
                status: self.status,
                workflow: self.name,
                limit: self.limit,
            })
            .await?;
        if runs.is_empty() {
            console.info("No workflow runs found.");
            return Ok(());
        }

        console.listing(
            vec!["ID", "Workflow", "Status", "Started at"],
            runs.iter().map(|run| {
                vec![
                    Cell::new(run.id),
                    Cell::new(&run.workflow),
                    Cell::new(run.status),
                    Cell::new(time(run.created_at)),
                ]
            }),
        );
        Ok(())
    }
}

/// Show a workflow run with its steps.
#[derive(clap::Parser)]
#[command(name = "workflow:show")]
struct Show {
    /// The run's ID.
    id: String,
}

#[crate::console::command]
impl Show {
    async fn handle(self, console: &mut Console) -> Result<u8> {
        let id = parse(&self.id)?;
        let store = store()?;
        let Some(run) = store.find(id).await? else {
            console.error(format!("no workflow run has the ID `{id}`"));
            return Ok(1);
        };
        let entries = store.entries(id).await?;

        show(&run, &entries, console);
        Ok(0)
    }
}

fn show(run: &RunRecord, entries: &[Entry], console: &mut Console) {
    console.line(format!("Run       {}", run.id));
    console.line(format!("Workflow  {}", run.workflow));
    console.line(format!("Status    {}", run.status));
    console.line(format!("Queue     {}:{}", run.connection, run.queue));
    console.line(format!("Input     {}", run.input));
    console.line(format!("Started   {}", time(run.created_at)));
    if let Some(finished_at) = run.finished_at {
        console.line(format!("Finished  {}", time(finished_at)));
    }
    if let Some(wake_at) = run.wake_at.filter(|_| !run.status.has_ended()) {
        console.line(format!("Wakes     {}", time(wake_at)));
    }
    if let Some(output) = &run.output {
        console.line(format!("Output    {output}"));
    }
    if let Some(error) = &run.error {
        console.line(format!("Error     {error}"));
    }
    if entries.is_empty() {
        return;
    }

    console.line("");
    console.listing(
        vec!["Kind", "Name", "Status", "Tries", "Took", "Error"],
        entries.iter().map(|entry| {
            let took = entry
                .finished_at
                .map(|finished_at| format!("{:#}", finished_at.duration_since(entry.started_at)))
                .unwrap_or_default();
            vec![
                Cell::new(entry.kind.as_str()),
                Cell::new(&entry.name),
                Cell::new(entry.status.as_str()),
                Cell::new(if entry.kind == super::store::Kind::Step {
                    entry.tries.to_string()
                } else {
                    String::new()
                }),
                Cell::new(took),
                Cell::new(entry.error.as_deref().unwrap_or_default()),
            ]
        }),
    );
}

/// Continue failed workflow runs from the step that failed.
#[derive(clap::Parser)]
#[command(name = "workflow:retry")]
struct Retry {
    /// The IDs of the failed runs.
    #[arg(required = true)]
    ids: Vec<String>,
}

#[crate::console::command]
impl Retry {
    async fn handle(self, console: &mut Console) -> Result<u8> {
        let store = store()?;
        let mut failing = false;
        for id in &self.ids {
            let id = parse(id)?;
            if !store.retry(id, now()).await? {
                console.error(format!("workflow run `{id}` hasn't failed"));
                failing = true;
                continue;
            }
            if let Some(run) = store.find(id).await? {
                advance::schedule(id, &run.connection, &run.queue, None).await?;
            }
            console.success(format!("Workflow run `{id}` retried."));
        }

        Ok(u8::from(failing))
    }
}

/// Cancel workflow runs.
#[derive(clap::Parser)]
#[command(name = "workflow:cancel")]
struct Cancel {
    /// The IDs of the runs.
    #[arg(required = true)]
    ids: Vec<String>,
}

#[crate::console::command]
impl Cancel {
    async fn handle(self, console: &mut Console) -> Result<u8> {
        let mut failing = false;
        for id in &self.ids {
            let id = parse(id)?;
            if advance::cancel(&Context::expect("a workflow command"), id).await? {
                console.success(format!("Workflow run `{id}` cancelled."));
            } else {
                console.error(format!("workflow run `{id}` has already ended, or doesn't exist"));
                failing = true;
            }
        }

        Ok(u8::from(failing))
    }
}

/// Wake overdue workflow runs.
#[derive(clap::Parser)]
#[command(name = "workflow:recover")]
struct Recover;

#[crate::console::command]
impl Recover {
    async fn handle(self, console: &mut Console) -> Result<()> {
        let runs = store()?.overdue(now()).await?;
        for run in &runs {
            advance::schedule(run.id, &run.connection, &run.queue, None).await?;
        }

        match runs.len() {
            0 => console.info("No overdue workflow runs found."),
            1 => console.success("1 workflow run woken."),
            woken => console.success(format!("{woken} workflow runs woken.")),
        }
        Ok(())
    }
}

/// Delete old workflow runs.
#[derive(clap::Parser)]
#[command(name = "workflow:prune")]
struct Prune {
    /// Delete runs that finished more than this many hours ago.
    #[arg(long, default_value_t = 24, value_name = "HOURS")]
    hours: u32,
    /// Also delete resumed values that no run has taken in this many hours.
    #[arg(long, value_name = "HOURS")]
    resumes: Option<u32>,
}

fn hours_ago(hours: u32) -> Timestamp {
    now()
        .checked_sub(SignedDuration::from_hours(i64::from(hours)))
        .unwrap_or(Timestamp::MIN)
}

#[crate::console::command]
impl Prune {
    async fn handle(self, console: &mut Console) -> Result<()> {
        let store = store()?;
        match store.prune(hours_ago(self.hours)).await? {
            0 => console.info("No finished workflow runs found."),
            1 => console.success("1 workflow run deleted."),
            deleted => console.success(format!("{deleted} workflow runs deleted.")),
        }
        let Some(hours) = self.resumes else {
            return Ok(());
        };
        match store.prune_resumes(hours_ago(hours)).await? {
            0 => console.info("No unclaimed resumes found."),
            1 => console.success("1 unclaimed resume deleted."),
            deleted => console.success(format!("{deleted} unclaimed resumes deleted.")),
        }
        Ok(())
    }
}
