# Workflows

- [Introduction](#introduction)
    - [How a run advances](#how-a-run-advances)
- [Setup](#setup)
    - [The workflow tables](#the-workflow-tables)
    - [Choosing a store](#choosing-a-store)
- [Defining workflows](#defining-workflows)
- [Starting runs](#starting-runs)
    - [Starting a run once](#starting-a-run-once)
    - [Attributes](#attributes)
    - [Deleting a run's data](#deleting-a-runs-data)
- [Steps](#steps)
    - [Retries and timeouts](#retries-and-timeouts)
    - [Permanent step failures](#when-a-step-fails-for-good)
    - [Parallel steps](#parallel-steps)
- [Sleeping](#sleeping)
- [Waiting and resuming](#waiting-and-resuming)
    - [Typed tokens](#typed-tokens)
    - [Resume URLs](#resume-urls)
    - [Inboxes](#inboxes)
- [Rules for `handle`](#rules-for-handle)
    - [Changing a workflow with runs in flight](#changing-a-workflow-with-runs-in-flight)
- [Inspecting and cancelling runs](#inspecting-and-cancelling-runs)
    - [Commands](#commands)
    - [Events](#events)
- [Writing a store](#writing-a-store)
- [Testing](#testing)
    - [Running a workflow in a test](#running-a-workflow-in-a-test)
    - [Faking starts](#faking-starts)

<a name="introduction"></a>
## Introduction

Some processes in your application span days rather than seconds. Onboarding a new user might involve sending a welcome email, waiting three days, sending tips if they haven't created a project, and waiting for a subscription before their trial ends. Implementing that flow with [queues](queues.md) alone requires chaining delayed jobs, tracking progress in status columns, and scheduling sweep commands for stalled users.

Workflows let you express that entire flow as a single async function. Laravel executes each step once, persists its result, and resumes execution across sleeps, external webhooks, deploys, and worker restarts:

```rust
// src/workflows/onboard_user.rs
use laravel::queue::Queueable;
use laravel::time::ToSpan;
use laravel::workflow::{Run, workflow};

#[derive(Queueable)]
pub struct OnboardUser {
    pub user_id: i64,
}

#[workflow]
impl OnboardUser {
    async fn handle(self, run: &Run) -> laravel::Result<String> {
        run.step("send welcome email", self.send_welcome_email()).await?;

        run.sleep(3.days()).await?;

        if run.step("count projects", self.count_projects()).await? == 0 {
            run.step("send tips", self.send_tips()).await?;
        }

        let subscribed = run
            .wait_for::<Subscribed>(format!("users.{}.subscribed", self.user_id))
            .timeout(11.days())
            .await?;

        match subscribed {
            Some(subscribed) => Ok(subscribed.plan),
            None => {
                run.step("end trial", self.end_trial()).await?;

                Ok("free".into())
            }
        }
    }
}
```

Control flow uses standard Rust `if`, `match`, `for`, and `Result` handling. Every durable operation is a method on `&Run`, making it explicit at each call site what Laravel persists.

<a name="how-a-run-advances"></a>
### How a run advances

Workflows run on your existing queue workers and connections, so there is no extra infrastructure to deploy. Each advance executes as a queued job: the worker invokes `handle` from the top, immediately replays any steps whose results are already stored, and runs the next unrecorded step.

When execution reaches a sleep, a wait, or a step retry backoff, the run suspends. The worker finishes the current job and schedules the next advance with the appropriate delay. No worker sits idle while a workflow sleeps, so a run waiting for two weeks consumes no resources in the meantime.

<a name="setup"></a>
## Setup

Workflows require a [queue worker](queues.md#running-the-worker) backed by a connection that supports delayed jobs, such as `database`, `redis`, or `sqs`, as well as a database Cargo feature for the default workflow store.

<a name="the-workflow-tables"></a>
### The workflow tables

The `database` workflow store persists runs across five tables on your default database connection. Because new applications do not include these tables by default, create them in a [migration](migrations.md) before starting a workflow:

```rust
// database/migrations/2026_01_01_000000_create_workflow_tables.rs
use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("workflow_runs", |table| {
            table.string("id").length(36).primary();
            table.string("workflow");
            table.long_text("input");
            table.long_text("context");
            table.string("connection");
            table.string("queue");
            table.string("status").length(16);
            table.long_text("output").nullable();
            table.text("error").nullable();
            table.big_integer("wake_at").nullable();
            table.big_integer("leased_until").nullable();
            table.big_integer("created_at");
            table.big_integer("finished_at").nullable();
            table.string("unique_key").nullable().unique();
            table.boolean("purge_data").default(false);

            table.index(["workflow", "id"]);
            table.index(["status", "wake_at"]);
            table.index("finished_at");
        })
        .await?;

    tx.schema()
        .create("workflow_steps", |table| {
            table.id();
            table.string("run_id").length(36);
            table.string("kind").length(8);
            table.string("name");
            table.string("status").length(16);
            table.integer("tries");
            table.long_text("output").nullable();
            table.text("error").nullable();
            table.big_integer("wake_at").nullable();
            table.big_integer("started_at");
            table.big_integer("finished_at").nullable();

            table.unique(["run_id", "kind", "name"]);
        })
        .await?;

    tx.schema()
        .create("workflow_waits", |table| {
            table.string("token");
            table.string("run_id").length(36);
            table.integer("number").nullable();
            table.big_integer("resumed_at").nullable();

            table.primary(["token", "run_id"]);
            table.index("run_id");
        })
        .await?;

    tx.schema()
        .create("workflow_resumes", |table| {
            table.string("token");
            table.big_integer("number");
            table.long_text("value");
            table.big_integer("created_at");

            table.primary(["token", "number"]);
        })
        .await?;

    tx.schema()
        .create("workflow_attributes", |table| {
            table.string("run_id").length(36);
            table.string("name");
            table.string("value");

            table.primary(["run_id", "name"]);
            table.index(["name", "value"]);
        })
        .await
}
```

To store these tables on a separate database connection, set `DB_WORKFLOW_CONNECTION`.

<a name="choosing-a-store"></a>
### Choosing a store

By default, Laravel stores workflow runs in the `database` store, switching to the `memory` store in tests so workflow tests do not require database tables. Set `WORKFLOW_STORE` to choose a different store. Because the `memory` store loses all state when the process exits, never use it in production.

You can define additional stores in `src/config/workflow.rs`, such as a database store targeting another connection or a custom store provided by a package:

```rust
// src/config/workflow.rs
use laravel::config::workflow::{DatabaseStore, Workflow};
use laravel::config::{self, Env};

#[config::section]
fn workflow(env: &Env) -> Workflow {
    let mut workflow = Workflow::from_env(env);

    workflow.add_store("database", DatabaseStore::new().connection("workflows"));

    workflow
}
```

<a name="defining-workflows"></a>
## Defining workflows

Like a [job](queues.md#creating-jobs), a workflow is a struct deriving `Queueable` paired with a `#[workflow]` impl. Place each workflow in its own file under `src/workflows/`.

The struct's fields form the workflow's input. Laravel persists them when the run starts and provides a fresh deserialized copy to `handle` on each advance. Model fields serialize only their primary keys and reload on every advance, so they always reflect the latest database state rather than the state when the run began. Only branch on mutable model columns inside a recorded step, and prefer storing IDs rather than models when rows may change while a run sleeps.

`handle` takes `self` and `&Run`, along with any `Inject<T>` services or `Section<T>` config sections in any order. It returns `laravel::Result<T>`, where `T` is `()` or any serializable output type.

`#[workflow]` accepts two options:

| Option | Description |
| --- | --- |
| `name = "users.onboard"` | Stable identifier persisted for runs. Defaults to the type's module path |
| `queue = "workflows"` | Default queue for the run's jobs when `on_queue` is not set at start |

In-flight runs resolve their workflow implementation by name, so renaming or moving a struct without an explicit `name` orphans active runs. Assign a stable `name` before deploying a workflow to production.

A workflow may also define a `failed` method that runs once when the run fails permanently. It receives `&laravel::Error` along with any `Inject<T>` services or `Section<T>` config sections, returning `()` or `laravel::Result<()>`, and Laravel reports any error it returns. Because `failed` restores the workflow from its stored input, it does not run if a model field's row was deleted. Listen for [`RunFailed`](#events) to observe every failure:

```rust
use laravel::container::Inject;
use laravel::workflow::{Run, workflow};

#[workflow(name = "orders.checkout")]
impl Checkout {
    async fn handle(self, run: &Run, payments: Inject<Payments>) -> laravel::Result<()> {
        run.step("charge card", payments.charge(self.order_id)).await?;

        Ok(())
    }

    async fn failed(self, error: &laravel::Error, slack: Inject<Slack>) {
        slack.alert(format!("checkout {} failed: {error}", self.order_id)).await;
    }
}
```

<a name="starting-runs"></a>
## Starting runs

`#[workflow]` generates a `start` method analogous to a job's `dispatch`. Awaiting it persists the run, queues its first advance, and returns the `RunId`:

```rust
use laravel::prelude::*;

use crate::workflows::OnboardUser;

pub async fn store(user: User) -> laravel::Result<Redirect> {
    OnboardUser { user_id: user.id }.start().await?;

    Ok(Redirect::to("/dashboard"))
}
```

You can route the run's jobs to a specific queue connection or queue, or delay when it starts. The connection and queue chosen at start apply for the entire lifetime of the run:

```rust
use laravel::time::ToSpan;

let run_id = OnboardUser { user_id: user.id }
    .start()
    .on_connection("redis")
    .on_queue("workflows")
    .delay(1.hours())
    .await?;
```

Starting a workflow inside `db::transaction` waits until the transaction commits and is discarded on rollback, as [dispatching a job](queues.md#database-transactions) does. Laravel captures the current [context values](context.md), such as the active tenant, and restores them on every advance.

<a name="starting-a-run-once"></a>
### Starting a run once

Duplicate form submissions or repeated webhooks can trigger the same workflow twice. To prevent duplicate runs, pass a uniqueness key to `unique`. If an active run already holds that key, `start` returns the existing run instead of creating a new one:

```rust
use laravel::prelude::*;
use laravel::workflow::Started;

pub async fn submit(Params(expense_id): Params<i64>) -> laravel::Result<Redirect> {
    let started = ApproveExpense { expense_id }
        .start()
        .unique(format!("expenses.{expense_id}"))
        .await?;

    if let Started::Existing(run_id) = started {
        tracing::info!(%run_id, "the expense is already waiting for approval");
    }

    Ok(Redirect::to("/expenses"))
}
```

A unique start resolves to `Started::New(run_id)` or `Started::Existing(run_id)`, and `started.id()` returns the `RunId` in either case. A run releases its key once it completes, fails, or is cancelled, so resubmitting an expense after rejection starts a new run. Inside `db::transaction`, `start` returns `Started::Pending` and checks uniqueness on commit.

<a name="attributes"></a>
### Attributes

Attributes attach searchable metadata to a run, such as its tenant or current stage. You can filter by them with `workflow:list --attribute` and inspect them via `workflow:show` or `RunInfo::attributes()`. Set initial attributes when starting a run:

```rust
let run_id = OnboardUser { user_id: user.id }
    .start()
    .attribute("tenant", "acme")
    .attribute("plan", "pro")
    .await?;
```

You can also update attributes as the workflow progresses so operators can see a run's current phase without inspecting individual steps. Later assignments overwrite earlier values for the same name:

```rust
run.step("charge card", self.charge_card()).await?;
run.set_attribute("phase", "shipping");
```

Attributes are persisted whenever an advance ends by sleeping, waiting, completing, or failing. Replays re-apply them in the same order without extra writes.

Keep attribute values short and non-sensitive, since they remain stored for the lifetime of the run.

<a name="deleting-a-runs-data"></a>
### Deleting a run's data

Workflow runs retain their input, step outputs, and final output until `workflow:prune` removes them. For workflows that handle sensitive data such as bank details, chain `purge_when_finished` to wipe those payloads as soon as the run completes, fails, or is cancelled:

```rust
let run_id = VerifyBankAccount { account_id }.start().purge_when_finished().await?;
```

The run still retains its ID, status, attributes, and step names and timestamps, so `workflow:list` and `workflow:show` continue to display it with `<data deleted>` in place of its input. `RunInfo::purged()` returns `true` and `output()` returns `None`, so persist any needed workflow output inside a step. A purged run that failed cannot be retried.

<a name="steps"></a>
## Steps

`run.step(name, work)` executes `work` once and persists its result under `name`. The work can be any future returning `laravel::Result<T>` where `T` is serializable, such as an async method on the workflow struct or an inline async block:

```rust
let receipt = run.step("charge card", self.charge_card()).await?;

let total = run
    .step("total the order", async {
        let order = Order::find_or_fail(self.order_id).await?;

        order.total().await
    })
    .await?;
```

Pass the future without awaiting it. Laravel awaits `work` only if the step has not been recorded yet; on subsequent advances, it returns the stored result immediately.

Step names identify recorded results across replays, appear in `workflow:show`, and let tests stub individual steps. Every step name must be unique within a run, so include a distinguishing index or key when calling steps in a loop:

```rust
for day in [1, 3, 7] {
    run.sleep(day.days()).await?;
    run.step(format!("send reminder {day}"), self.send_reminder(day)).await?;
}
```

<a name="retries-and-timeouts"></a>
### Retries and timeouts

By default, a failing step is retried up to three times with backoffs of 10 seconds and 1 minute. Panics count as failed attempts. You can customize a step's retry count, backoff schedule, and timeout:

```rust
let receipt = run
    .step("charge card", self.charge_card())
    .tries(5)
    .backoff([10.seconds(), 1.minutes(), 10.minutes()])
    .timeout(30.seconds())
    .await?;
```

The run suspends during each backoff delay so no worker is tied up waiting. When `backoff` is a list, the final duration repeats for any remaining retries.

Some external failures tell you when to retry, such as an API returning a `Retry-After` header. Return `workflow::retry_after(when, error)` to override the step's backoff with a specific span or timestamp. The retry still counts toward the step's `tries`:

```rust
use laravel::http::client;
use laravel::prelude::*;
use laravel::workflow;

#[derive(Debug, thiserror::Error)]
#[error("the CRM is busy")]
struct CrmBusy;

async fn sync_contacts(&self) -> laravel::Result<()> {
    let response = client::post("https://crm.example.com/contacts/sync").await?;

    if response.status() == StatusCode::TOO_MANY_REQUESTS {
        let seconds: i64 = response
            .header("retry-after")
            .and_then(|seconds| seconds.parse().ok())
            .unwrap_or(60);

        return Err(workflow::retry_after(seconds.seconds(), CrmBusy));
    }

    Ok(())
}
```

If a worker crashes after a step completes external work but before Laravel records its result, the step will run again, so design steps to be idempotent. Inside a step, `workflow::current_step()` returns the active step handle whose `key()` combines the run ID and step name deterministically across retries. Pass `step.key()` as an idempotency key to payment gateways or external APIs to prevent duplicate side effects:

```rust
use serde_json::json;

async fn charge_card(&self) -> laravel::Result<()> {
    let step = workflow::current_step();

    client::post("https://payments.example.com/charges")
        .header("Idempotency-Key", step.key())
        .json(json!({ "order_id": self.order_id }))
        .await?;

    Ok(())
}
```

You can also inspect `step.attempt()` to see the 1-based attempt number, such as when adjusting behavior on the final retry.

<a name="when-a-step-fails-for-good"></a>
### Permanent step failures

To fail a step immediately without retrying, such as when a card is declined by the bank, wrap the error with `workflow::fatal`:

```rust
use laravel::workflow;

async fn charge_card(&self) -> laravel::Result<Receipt> {
    self.gateway.charge(self.order_id).await.map_err(workflow::fatal)
}
```

When a step exhausts its retries or returns `fatal`, `run.step(..).await` resolves to a `workflow::StepFailed` error containing the step name and final error. Propagating it with `?` fails the run. On every subsequent replay, the step returns that recorded error so error handling and branching behave identically across replays.

You can express compensating transactions in plain Rust. For example, a travel booking workflow can cancel the flight if booking the hotel fails:

```rust
let flight = run.step("book flight", self.book_flight()).await?;

if let Err(error) = run.step("book hotel", self.book_hotel()).await {
    run.step("cancel flight", self.cancel_flight(&flight)).await?;

    return Err(error);
}
```

`"cancel flight"` is a normal workflow step, so Laravel retries and records it like `"book flight"` and `"book hotel"`.

<a name="parallel-steps"></a>
### Parallel steps

Use `task::try_join!` to run multiple steps concurrently and short-circuit on the first error:

```rust
use laravel::task;

let (projects, teammates) = task::try_join!(
    run.step("count projects", self.count_projects()),
    run.step("count teammates", self.count_teammates()),
)?;
```

Steps joined with `task::try_join!` execute concurrently within the same worker process. To fan work out across multiple workers, dispatch queued jobs from a step.

<a name="sleeping"></a>
## Sleeping

Call `run.sleep(3.days())` to suspend a run for a duration, or `run.sleep_until(time)` to wait until a specific `Timestamp` or `ZonedDateTime`. Sequential sleeps are numbered automatically, appearing in `workflow:show` as `sleep 1`, `sleep 2`, and so on, though you may label any sleep with `.named("trial grace period")`. Sleeps inside concurrent blocks such as `task::try_join!` must be named explicitly; otherwise the run fails with a descriptive error:

```rust
task::try_join!(
    run.sleep(1.hours()).named("cooling off"),
    run.step("notify the team", self.notify_team()),
)?;
```

Because sleeps are implemented as delayed queue jobs, they require a queue connection that supports delays. SQS FIFO queues do not support delays, and the `sync` connection executes jobs immediately, pausing at the first sleep until a test or `workflow:recover` advances the run.

<a name="waiting-and-resuming"></a>
## Waiting and resuming

`run.wait_for::<T>(token)` suspends the run until another part of your application delivers a value via `workflow::resume(token, value)`. For example, this workflow pauses until a manager approves or rejects an expense:

```rust
use laravel::workflow::{Run, workflow};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub enum Decision {
    Approved,
    Rejected { reason: String },
}

#[workflow]
impl ApproveExpense {
    async fn handle(self, run: &Run) -> laravel::Result<()> {
        run.step("ask the manager", self.ask_manager()).await?;

        let decision = run
            .wait_for::<Decision>(format!("expenses.{}.decision", self.expense_id))
            .await?;

        match decision {
            Decision::Approved => run.step("pay out", self.pay_out()).await,
            Decision::Rejected { reason } => run.step("notify the employee", self.reject(&reason)).await,
        }
    }
}
```

The approval email links to a route whose handler resumes the waiting run:

```rust
use laravel::prelude::*;
use laravel::workflow;

pub async fn approve(Params(expense_id): Params<i64>) -> laravel::Result<Redirect> {
    workflow::resume(format!("expenses.{expense_id}.decision"), Decision::Approved).await?;

    Ok(Redirect::to("/expenses"))
}
```

A wait token is an identifier, not a secret. Anyone who can reach the route can resume the run, so protect the route using a [policy](authorization.md) or a [signed URL](urls.md#signed-urls).

Chaining `.timeout(span)` changes the wait's return type to `Option<T>`, yielding `None` if the duration elapses before a resume arrives. See the [introduction](#introduction) for an example that ends a trial after 11 days.

To inspect waiting runs before resuming them, such as verifying that the signed-in user manages that expense, call `workflow::waiting_for(token)`. It returns `RunInfo` entries, including their attributes, for runs currently waiting on that token:

```rust
let waiting = workflow::waiting_for(format!("expenses.{expense_id}.decision")).await?;

for run in waiting {
    // Check run.attributes() before resuming...
}
```

Runs that have not yet reached their wait are not included.

`workflow::resume` returns `Resumed::Delivered` when a waiting run consumes the value, or `Resumed::Kept` when no run is currently waiting on that wait token. A resume that arrives early, such as a fast payment webhook, is stored until the run reaches its wait, and multiple early resumes are delivered in arrival order. A run that already consumed a value or finished ignores subsequent resumes, so a stale link click returns `Kept`. Inside `db::transaction`, `resume` executes on commit and returns `Resumed::Pending`.

<a name="typed-tokens"></a>
### Typed tokens

With string tokens, the workflow and the handler that resumes it are decoupled, so nothing stops a handler from sending the wrong type and causing a deserialization failure at runtime. Define a helper returning `workflow::Token<T>` so both sides share the same token string and payload type at compile time:

```rust
use laravel::workflow::Token;

pub fn decision(expense_id: i64) -> Token<Decision> {
    Token::new(format!("expenses.{expense_id}.decision"))
}
```

The workflow can then wait without specifying a turbofish, and the handler is type-checked against `Decision`:

```rust
// In the workflow...
let decided = run.wait_for(decision(self.expense_id)).await?;

// In the route's handler...
workflow::resume(decision(expense_id), Decision::Approved).await?;
```

Plain strings remain supported wherever a token is accepted. `Token<T>` serializes as its underlying string, so you can store one on models or workflow structs.

<a name="resume-urls"></a>
### Resume URLs

When a route exists solely to resume a workflow, like the `approve` handler above, Laravel can generate signed URLs for you in two styles.

`workflow::resume_url(token, value)` creates a signed link embedding a fixed payload, such as an "Approve" button in an email that resumes the run with `Decision::Approved`:

```rust
use laravel::time::ToSpan;
use laravel::workflow;

// In a step: a link to email to the manager...
let approve = workflow::resume_url("expenses.42.decision", Decision::Approved)?.expires(3.days());

// In `handle`: the run waits here until someone opens the link...
let decision = run.wait_for::<Decision>("expenses.42.decision").await?;
```

`workflow::webhook_url(token)` creates a signed callback URL for external services, such as a receipt scanner, where the workflow receives the JSON request body posted to the URL:

```rust
use serde::Deserialize;

#[derive(Deserialize)]
pub struct Scan {
    pub total_cents: i64,
}

// In a step: send `callback.to_string()` to the scanner with the receipt...
let callback = workflow::webhook_url("expenses.42.scan")?;

// In `handle`: the run waits here until the scanner POSTs `{"total_cents": 4200}`...
let scan = run.wait_for::<Scan>("expenses.42.scan").await?;
```

When you don't need a custom token string, call `run.wait::<T>()` to generate a deterministic token derived from the run's ID. Create the wait handle, generate its URLs, send them inside a step, and then await the wait:

```rust
let decision = run.wait::<Decision>();
let approve = decision.resume_url(Decision::Approved)?.to_string();

run.step("email the manager", self.ask_manager(approve)).await?;

let decision = decision.timeout(3.days()).await?;
```

`decision.webhook_url()` builds a webhook URL from the wait, and `decision.token()` returns its generated wait token for use with `workflow::resume`. Anonymous waits are numbered in the order `handle` creates them, so inserting a new anonymous wait before an existing one shifts its wait token and invalidates links already sent by in-flight runs. When a workflow may change while runs are waiting, or external code needs to locate the wait, use `run.wait_for` with an explicit wait token. In tests, the first anonymous wait uses `format!("{}.1", run.id())`.

The URL is signed with `APP_KEY` so neither the wait token nor its payload can be tampered with. A `GET` or `POST` resumes the run immediately, while `HEAD` requests sent by link scanners do nothing. `.expires(span)` limits how long the link remains valid; without it, the link never expires, though once a run consumes a value, later requests have no effect. Build the URL inside the step that sends it so `.expires` counts from send time. Building the URL performs no I/O, so replays remain side-effect-free.

By default, Laravel serves these URLs automatically and responds with `202 Accepted`. To return a custom view, JSON payload, or redirect instead, chain `respond` with one of your route handlers and its parameters, and accept `workflow::Resume<T>` as the handler's final parameter:

```rust
use laravel::prelude::*;
use laravel::view::View;
use laravel::workflow::{self, Resume, Resumed};

pub async fn decided(
    Params(expense_id): Params<i64>,
    resume: Resume<Decision>,
) -> View {
    let approved = matches!(resume.value, Decision::Approved);
    let already_decided = resume.outcome == Resumed::Kept;

    view(
        "expenses.decided",
        data! {
            expense_id => expense_id,
            approved => approved,
            already_decided => already_decided,
        },
    )
}
```

```rust
let approve = workflow::resume_url("expenses.42.decision", Decision::Approved)?
    .expires(3.days())
    .respond(expenses::decided, 42)?;
```

Extracting `Resume<T>` verifies the signature, resumes the workflow before your handler runs, and provides the decoded payload. Invalid or expired signatures return `403` without invoking the handler. `resume.outcome` is `Resumed::Kept` if the run had already consumed an earlier resume, such as when a user clicks the link twice. Routes that do not extract `Resume<T>` fail to compile with `respond`. Route middleware runs beforehand, so attaching `Authenticate` ensures only signed-in users can resume the run.

Because the signature only proves that Laravel generated the URL and not who opened it, anyone with the link can trigger it, including automated email link scanners. For sensitive approvals, protect the route with `Authenticate` or link to a confirmation page that calls `workflow::resume` on form submission.

Webhook requests whose body is not valid JSON receive a `400` response while the run keeps waiting. By default, the workflow decodes the body as `T` during its next advance, failing the run if the schema does not match. To validate and reject malformed payloads immediately with `400`, handle the webhook through a `respond` route extracting `Resume<T>`, registered outside the `web` middleware group since external services do not send CSRF tokens.

<a name="inboxes"></a>
### Inboxes

When a workflow needs to receive multiple messages over time, such as collecting two approvals for a large expense or tracking a support conversation, use `run.inbox_for::<T>(token)`. Each `.next()` suspends the run until another message arrives, yielding messages in arrival order:

```rust
use std::collections::HashSet;

use laravel::queue::Queueable;
use laravel::time::ToSpan;
use laravel::workflow::{Run, workflow};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub struct Vote {
    pub approver_id: i64,
    pub approve: bool,
}

#[derive(Serialize, Deserialize)]
pub enum Outcome {
    Approved,
    Rejected,
    Expired,
}

#[derive(Queueable)]
pub struct ApproveLargeExpense {
    pub expense_id: i64,
}

#[workflow]
impl ApproveLargeExpense {
    async fn handle(self, run: &Run) -> laravel::Result<Outcome> {
        let mut votes = run.inbox_for::<Vote>(format!("expenses.{}.votes", self.expense_id));
        run.step("ask the approvers", self.ask_approvers()).await?;

        let mut approvers = HashSet::new();

        while let Some(vote) = votes.next().timeout(5.days()).await? {
            if !vote.approve {
                return Ok(Outcome::Rejected);
            }

            approvers.insert(vote.approver_id);

            if approvers.len() == 2 {
                return Ok(Outcome::Approved);
            }
        }

        Ok(Outcome::Expired)
    }
}
```

Each approver's vote is delivered via `workflow::resume(format!("expenses.{expense_id}.votes"), vote)` in a route handler. The loop exits when your code returns or breaks, or when `.timeout(span)` elapses and `next()` returns `None`. The timeout applies per read, and any message arriving after a timed-out read is delivered to the next read.

`run.inbox::<T>()` generates a wait token automatically like `run.wait::<T>()`, and `votes.resume_url(value)` and `votes.webhook_url()` build its [URLs](#resume-urls). Build those URLs before the first read and send them inside a step. Because every request appends another message, clicking a link twice sends two votes, so deduplicate by approver ID as the `HashSet` above does rather than counting raw messages.

An inbox delivers messages that arrived before the run reached it, and every run reading that wait token sees all of its messages. Because messages replay on every advance, a run may read from a single inbox at most 1,000 times before failing. For longer conversations, finish the run and start a new one. `workflow:show` displays each inbox read using its wait token and sequence number, such as `expenses.42.votes #2`.

<a name="rules-for-handle"></a>
## Rules for `handle`

Because `handle` replays from the top on every advance, it must follow deterministic control flow. Laravel enforces what it can and fails the run with a descriptive error if a rule is violated:

- **Perform all I/O inside steps.** A database query or HTTP call outside a step may return different results on replay. If `handle` awaits anything other than an operation on `&Run`, the run fails and reports the last step it passed.
- **Branch only on workflow inputs and recorded step, sleep, or wait results.** Read the current time and random values inside steps. `run.id()` and `run.started_at()` are deterministic across replays and safe to call anywhere.
- **Keep step names and wait tokens unique within a run.** Reusing a step name or wait token fails the run, as does reading from the same inbox token through two separate `Inbox` handles.
- **Use explicit tokens in concurrent code.** Calling `run.wait::<T>()` or `run.inbox::<T>()` inside `task::try_join!` fails the run because anonymous numbering can shift across replays. Use `run.wait_for` or `run.inbox_for` with explicit tokens instead.
- **Avoid `task::select!` and spawning tasks around steps.** A cancelled branch stops mid-step and restarts on the next advance. Use `.timeout(..)` on waits when racing against a deadline.

<a name="changing-a-workflow-with-runs-in-flight"></a>
### Changing a workflow with runs in flight

When a sleeping run resumes, it executes against your currently deployed code. Explicit step names keep most changes safe:

| Change | Effect on in-flight runs |
| --- | --- |
| Add a step | Runs the new step once reached |
| Remove a step | Ignores the previously recorded result |
| Rename a step | Executes it again under the new name, so avoid renaming steps with side effects |
| Change a step's output type | Fails naming the step unless stored JSON still deserializes; use `#[serde(default)]` and `#[serde(alias)]` |
| Rewrite the flow | Introduce a new workflow struct and retain the old one until existing runs finish |

<a name="inspecting-and-cancelling-runs"></a>
## Inspecting and cancelling runs

`workflow::find` loads a run by ID, returning its status, steps, and output or error. `RunInfo` implements `Serialize`, so a handler can return it directly as JSON for a progress page:

```rust
use laravel::prelude::*;
use laravel::workflow::{self, RunId, RunInfo};

pub async fn show(Params(run_id): Params<RunId>) -> laravel::Result<Json<RunInfo>> {
    let run = workflow::find(run_id).await?.or_abort(404)?;

    Ok(Json(run))
}
```

`RunInfo` provides `status()`, `steps()` with attempt counts and timing, `output::<T>()`, `error()`, `attributes()`, and `waiting_for()`. On a wait record, `timed_out()` distinguishes timed-out waits from resumed ones.

Call `workflow::cancel(run_id)` to stop an active run and dispatch `RunCancelled`, matching the `workflow:cancel` command. Any currently executing step finishes, and no further steps start. You can optionally attach a reason that appears in `workflow:show`, `RunInfo::error()`, and the `RunCancelled` event:

```rust
workflow::cancel(run_id).reason("the customer closed their account").await?;
```

`RunId` binds and deserializes as a UUID column, so models can store references to runs they started.

<a name="commands"></a>
### Commands

| Command | Description |
| --- | --- |
| `workflow:list` | Lists runs, newest first. Filter with `--status=failed`, `--name=users.onboard`, and `--attribute tenant=acme` |
| `workflow:show {id}` | Displays a run's input, status, attributes, output or error, and each step's attempts, timing, and errors |
| `workflow:retry {id}` | Resumes a failed run from the failing step while keeping earlier recorded steps intact and resetting the step's retries |
| `workflow:cancel {id}` | Cancels active runs. Pass `--reason="..."` to record why |
| `workflow:recover` | Requeues runs whose sleep, timeout, retry, or resume is due without a pending wake-up job |
| `workflow:prune` | Removes runs finished more than 24 hours ago. Customize retention with `--hours=72`, and prune unconsumed resumes with `--resumes=720` |

After fixing a bug that caused a run to fail, `workflow:retry` resumes execution from the failing step without repeating earlier side effects such as welcome emails.

When invoked without IDs, `workflow:cancel` targets unfinished runs matching `--status`, `--name`, and `--attribute`, capped at `--limit` which defaults to 50. It prompts for confirmation unless you pass `--force`:

```shell
cargo run -- workflow:cancel --attribute tenant=acme --reason="the tenant closed their account"
```

Pass `--json` to `workflow:list` or `workflow:show {id}` for single-line JSON output suitable for scripts and dashboards.

Because wake-ups are scheduled as delayed queue jobs, a worker crash between persisting a run and enqueueing its wake-up, or a cleared queue, can leave a run stranded. [Schedule](scheduling.md) `workflow:recover` and `workflow:prune` in `src/console/mod.rs` to recover stranded runs and keep your workflow tables clean:

```rust
use laravel::schedule::{self, Schedule};

#[schedule::tasks]
fn schedule(schedule: &mut Schedule) {
    schedule.command("workflow:recover").every_five_minutes();
    schedule.command("workflow:prune").daily();
}
```

<a name="events"></a>
### Events

Laravel dispatches events from `laravel::workflow::events`: `RunCompleted` when a workflow finishes, `RunFailed` after a permanent failure and its `failed` hook, and `RunCancelled` with its `reason` when a run is cancelled. Failed runs are also reported to your exception handler, and retrying steps log warnings on the `laravel::workflow` target. Listeners inherit the run's context values:

```rust
use laravel::Application;
use laravel::event::Event;
use laravel::workflow::events::RunFailed;

Application::configure().with_events(|events, _| {
    events.listen(|event: Event<RunFailed>| async move {
        tracing::error!(run = %event.run_id, error = %event.error, "A workflow run failed");
    });
});
```

Each advance of a run creates a [tracing](tracing.md) span named after the workflow, such as `workflow users.onboard`, nested inside the queued job's span. Each step attempt creates a child span such as `step charge card` recording the run ID, step name, and attempt number. Both spans are marked failed on error, and jobs that start or resume a run continue the caller's trace so the triggering request and first advance appear in one trace.

<a name="writing-a-store"></a>
## Writing a store

To persist workflow runs in another backend, such as DynamoDB, implement `laravel::workflow::store::Store`. Laravel handles replay orchestration, step retries, serialization, and job dispatching, so a custom store only handles persistence and atomic coordination. See the `Store` trait's Rustdoc for each method and the three operations that must be atomic: claiming a run lease, sequencing resume values for a token, and matching a wait against a resume for a token.

Register the store driver by name in `src/app.rs` or a package service provider:

```rust
use laravel::container::Registrar;
use laravel::foundation::ServiceProvider;

impl ServiceProvider for DynamoWorkflowServiceProvider {
    fn register(&self, app: &mut Registrar) {
        app.workflow().extend("dynamodb", async |_app, definition| {
            let settings = definition.settings::<DynamoSettings>()?;

            DynamoStore::connect(&settings.table).await
        });
    }
}
```

Then configure a store using that driver and select it with `WORKFLOW_STORE=dynamodb`:

```rust
// src/config/workflow.rs
use laravel::config::workflow::{StoreConfig, Workflow};
use laravel::config::{self, Env};

#[config::section]
fn workflow(env: &Env) -> Workflow {
    let mut workflow = Workflow::from_env(env);

    workflow.add_store(
        "dynamodb",
        StoreConfig::custom("dynamodb").settings(DynamoSettings { table: "workflows".into() }),
    );

    workflow
}
```

<a name="testing"></a>
## Testing

In tests, Laravel uses the `memory` workflow store and the `sync` queue connection by default, so workflow tests require neither database tables nor a running worker.

<a name="running-a-workflow-in-a-test"></a>
### Running a workflow in a test

`app.workflow(..)` starts a run and advances it until it completes or suspends. You can then move the clock with `app.travel` and call `run.advance()` to simulate a worker waking the run:

```rust
use laravel::mail;
use laravel::testing::prelude::*;

#[laravel::test]
async fn the_trial_ends_without_a_subscription(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    let user = User::factory().create().await?;

    let run = app.workflow(OnboardUser { user_id: user.id }).await;

    mail.assert_sent::<Welcome>();
    run.assert_sleeping();

    app.travel(3.days());
    run.advance().await;
    run.assert_waiting_for(format!("users.{}.subscribed", user.id));

    app.travel(11.days());
    run.advance().await;
    run.assert_completed_with("free");

    Ok(())
}
```

Call `run.resume(token, value)` to deliver a value to a wait or inbox and immediately advance the run. `run.assert_waiting_for(token)` works for both waits and inboxes. Additional assertions include `assert_completed`, `assert_completed_with`, `assert_failed`, `assert_failed_with(message)`, `assert_retrying(name)`, `assert_step_ran(name)`, `assert_step_not_ran(name)`, and `assert_step_tries(name, count)`.

Because steps are named, you can stub a step's output directly in a test without faking the underlying service:

```rust
let run = app
    .workflow(Checkout { order_id: 1 })
    .with_step("charge card", Receipt { id: "re_1".into() })
    .await;
```

Stubbed steps record as completed with zero attempts, so `run.assert_step_tries("charge card", 0)` verifies the stub was used.

<a name="faking-starts"></a>
### Faking starts

When testing a route handler that only needs to verify a workflow was started, call `workflow::fake()` to record starts without saving or executing them:

```rust
use laravel::testing::prelude::*;
use laravel::workflow;

#[laravel::test]
async fn registering_starts_onboarding(app: Application) {
    let workflows = workflow::fake();

    app.post("/register")
        .json(json!({ "email": "taylor@laravel.com" }))
        .await
        .assert_redirect();

    workflows.assert_started::<OnboardUser>();
    workflows.assert_started_where::<OnboardUser>(|run| run.user_id == 1);
}
```

The fake also provides `assert_started_times::<T>(count)` and `assert_nothing_started()`, remaining active until its handle is dropped.
