//! The `cloud` driver: Laravel Cloud's managed queues.
//!
//! Managed queues are SQS queues. When Laravel Cloud runs its agent beside a worker, the agent
//! receives the worker's messages and owns their reservations: the worker asks it for the next
//! job over a Unix socket, and reports each job's outcome back. A release sends the job's next
//! message to SQS, as the `sqs` driver does, and reports the old message as processed.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::sqs::{Envelope, Reserved, Sqs, SqsDriver, SqsJob};
use super::{Driver, ReservedJob};
use crate::config::queue::CloudQueue;
use crate::{Error, Result};

/// The `cloud` driver: SQS, with the agent handing out jobs when it's enabled.
pub(crate) struct CloudDriver {
    sqs: SqsDriver,
    agent: Option<Arc<Agent>>,
}

impl CloudDriver {
    pub(crate) async fn connect(config: &CloudQueue) -> Result<Self> {
        Ok(Self {
            sqs: SqsDriver(Arc::new(Sqs::connect(&config.connection).await)),
            agent: config.agent.as_deref().map(Agent::new).transpose()?.map(Arc::new),
        })
    }
}

impl Driver for CloudDriver {
    type Job = CloudJob;

    async fn push(&self, queue: &str, payload: String, delay: Duration) -> Result<()> {
        self.sqs.push(queue, payload, delay).await
    }

    /// The agent serves one queue, so a worker for several queues receives from SQS itself.
    async fn reserve(&self, queues: &[String]) -> Result<Option<CloudJob>> {
        match (&self.agent, queues) {
            (Some(agent), [queue]) => agent.next(&self.sqs.0, queue).await,
            _ => Ok(self.sqs.reserve(queues).await?.map(CloudJob::Sqs)),
        }
    }

    async fn clear(&self, queue: &str) -> Result<u64> {
        self.sqs.clear(queue).await
    }
}

/// A job from a managed queue: received from SQS, or handed out by the agent.
pub(crate) enum CloudJob {
    Sqs(SqsJob),
    Agent(AgentJob),
}

impl ReservedJob for CloudJob {
    fn queue(&self) -> &str {
        match self {
            Self::Sqs(job) => job.queue(),
            Self::Agent(job) => &job.queue,
        }
    }

    fn payload(&self) -> &str {
        match self {
            Self::Sqs(job) => job.payload(),
            Self::Agent(job) => &job.reserved.payload,
        }
    }

    fn attempts(&self) -> u32 {
        match self {
            Self::Sqs(job) => job.attempts(),
            Self::Agent(job) => job.reserved.attempts,
        }
    }

    fn failures(&self) -> u32 {
        match self {
            Self::Sqs(job) => job.failures(),
            Self::Agent(job) => job.reserved.failures,
        }
    }

    fn abandoned(&self) -> bool {
        match self {
            Self::Sqs(job) => job.abandoned(),
            Self::Agent(job) => job.reserved.abandoned,
        }
    }

    /// The agent keeps the reservations of the jobs it hands out.
    async fn renew(&self) -> Result<bool> {
        match self {
            Self::Sqs(job) => job.renew().await,
            Self::Agent(_) => Ok(true),
        }
    }

    async fn delete(&self) -> Result<bool> {
        match self {
            Self::Sqs(job) => job.delete().await,
            Self::Agent(job) => {
                job.agent.processed(job).await?;
                Ok(true)
            }
        }
    }

    async fn release(&self, delay: Duration, failures: u32) -> Result<bool> {
        match self {
            Self::Sqs(job) => job.release(delay, failures).await,
            Self::Agent(job) => {
                job.sqs.send(&job.url, job.reserved.released(failures), delay).await?;
                job.agent.processed(job).await?;
                Ok(true)
            }
        }
    }
}

/// A job the agent handed out.
pub(crate) struct AgentJob {
    agent: Arc<Agent>,
    sqs: Arc<Sqs>,
    message_id: String,
    receipt: Option<String>,
    url: String,
    queue: String,
    reserved: Reserved,
}

/// Laravel Cloud's agent, over its Unix socket.
struct Agent {
    client: reqwest::Client,
}

/// The next job, as the agent hands it out.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Message {
    message_id: Option<String>,
    receipt_handle: Option<Value>,
    #[serde(default)]
    body: Value,
    #[serde(default)]
    attributes: Value,
    queue_url: Option<String>,
}

/// A job's outcome, as the agent takes it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Outcome<'a> {
    message_id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    receipt_handle: Option<&'a str>,
    status: &'a str,
}

impl Agent {
    /// How long the agent may hold a request for the next job before saying there's none.
    const NEXT_TIMEOUT: Duration = Duration::from_secs(65);

    /// How long the agent may take to accept an outcome.
    const RESULT_TIMEOUT: Duration = Duration::from_secs(10);

    #[cfg(unix)]
    fn new(socket: &Path) -> Result<Self> {
        let client = reqwest::Client::builder()
            .unix_socket(socket)
            .build()
            .map_err(|error| {
                Error::msg(
                    500,
                    format!("The Laravel Cloud agent's client couldn't be built: {error}"),
                )
            })?;

        Ok(Self { client })
    }

    #[cfg(not(unix))]
    fn new(_socket: &Path) -> Result<Self> {
        Err(Error::msg(500, "The Laravel Cloud agent needs a Unix socket"))
    }

    /// Ask the agent for the next job, which it holds the request for until one arrives.
    async fn next(self: &Arc<Self>, sqs: &Arc<Sqs>, queue: &str) -> Result<Option<CloudJob>> {
        let response = self
            .client
            .get("http://localhost/next")
            .timeout(Self::NEXT_TIMEOUT)
            .send()
            .await
            .map_err(|error| unreachable(&error))?;
        let status = response.status();
        if status == reqwest::StatusCode::NO_CONTENT {
            return Ok(None);
        }
        if status != reqwest::StatusCode::OK {
            return Err(Error::msg(
                500,
                format!("The Laravel Cloud agent returned HTTP {status} for the next job"),
            ));
        }

        let body = response.bytes().await.map_err(|error| unreachable(&error))?;
        let message: Message = serde_json::from_slice(&body).map_err(|error| {
            Error::msg(
                500,
                format!("The Laravel Cloud agent returned a job that couldn't be read: {error}"),
            )
        })?;
        let Some(message_id) = message.message_id.filter(|id| !id.is_empty()) else {
            return Ok(None);
        };
        let received = match message.attributes.get("ApproximateReceiveCount") {
            Some(Value::Number(count)) => count.as_u64(),
            Some(Value::String(count)) => count.parse().ok(),
            _ => None,
        };
        let body = match message.body {
            Value::String(body) => body,
            _ => String::new(),
        };
        let url = match message.queue_url {
            Some(url) => url,
            None => sqs.url(queue).await?,
        };

        Ok(Some(CloudJob::Agent(AgentJob {
            agent: Arc::clone(self),
            sqs: Arc::clone(sqs),
            message_id,
            receipt: match message.receipt_handle {
                Some(Value::String(receipt)) => Some(receipt),
                _ => None,
            },
            url,
            queue: queue.to_owned(),
            reserved: Reserved::new(
                Envelope::read(body),
                received.and_then(|count| u32::try_from(count).ok()).unwrap_or(1).max(1),
            ),
        })))
    }

    /// Tell the agent a job's message is done with, so it deletes the message.
    async fn processed(&self, job: &AgentJob) -> Result<()> {
        let outcome = Outcome {
            message_id: &job.message_id,
            receipt_handle: job.receipt.as_deref(),
            status: "processed",
        };
        let body = serde_json::to_vec(&outcome)
            .map_err(|error| Error::msg(500, format!("A job's outcome couldn't be encoded: {error}")))?;

        let response = self
            .client
            .post("http://localhost/result")
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body)
            .timeout(Self::RESULT_TIMEOUT)
            .send()
            .await
            .map_err(|error| unreachable(&error))?;
        if !response.status().is_success() {
            return Err(Error::msg(
                500,
                format!(
                    "The Laravel Cloud agent returned HTTP {} for a job's outcome",
                    response.status()
                ),
            ));
        }

        Ok(())
    }
}

fn unreachable(error: &reqwest::Error) -> Error {
    Error::msg(500, format!("The Laravel Cloud agent is unreachable: {error}"))
}
