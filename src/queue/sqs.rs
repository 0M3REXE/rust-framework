//! The `sqs` driver: jobs in Amazon SQS queues.
//!
//! SQS can't change a message's body, and its receive count is approximate, so each message
//! carries the job's runs and failures in an envelope around its payload. A release sends a new
//! message with updated counts and deletes the old one. SQS's receive count then only says
//! whether a message's previous reservation lapsed. Messages wait at most 15 minutes, so a longer
//! delay is sent in hops of up to 15 minutes, with the time the job becomes available.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aws_sdk_sqs::Client;
use aws_sdk_sqs::config::{BehaviorVersion, Credentials, Region};
use aws_sdk_sqs::error::{DisplayErrorContext, ProvideErrorMetadata};
use aws_sdk_sqs::types::{MessageSystemAttributeName, QueueAttributeName};
use serde::{Deserialize, Serialize};

use super::payload::unix_now;
use super::{Driver, LEASE, ReservedJob};
use crate::config::queue::SqsQueue;
use crate::{Error, Result};

/// The longest SQS delays a message, in seconds.
const MAX_DELAY: i64 = 15 * 60;

/// The reservation's length, as SQS's visibility timeout.
const VISIBILITY: i32 = LEASE.as_secs() as i32;

/// A connection to SQS, and how it names its queues.
pub(crate) struct Sqs {
    client: Client,
    prefix: String,
    suffix: String,
    /// Queue URLs looked up by name, for connections without a prefix.
    urls: Mutex<HashMap<String, String>>,
}

impl Sqs {
    /// A client for the connection's region, endpoint and credentials. No request is sent.
    pub(crate) async fn connect(config: &SqsQueue) -> Self {
        let mut loader = aws_config::defaults(BehaviorVersion::latest());
        if let Some(region) = &config.region {
            loader = loader.region(Region::new(region.clone()));
        }
        if let Some(endpoint) = &config.endpoint {
            loader = loader.endpoint_url(endpoint);
        }
        if let Some(credentials) = &config.credentials {
            loader = loader.credentials_provider(Credentials::new(
                &credentials.key,
                &credentials.secret,
                credentials.token.clone(),
                None,
                "laravel",
            ));
        }

        Self {
            client: Client::new(&loader.load().await),
            prefix: config.prefix.trim_end_matches('/').to_owned(),
            suffix: config.suffix.clone(),
            urls: Mutex::default(),
        }
    }

    /// A queue's URL: the name itself when it's a URL, the prefix and the suffixed name, or the
    /// URL SQS has for the suffixed name.
    pub(crate) async fn url(&self, queue: &str) -> Result<String> {
        if queue.starts_with("https://") || queue.starts_with("http://") {
            return Ok(queue.to_owned());
        }
        let name = format!("{queue}{}", self.suffix);
        if !self.prefix.is_empty() {
            return Ok(format!("{}/{name}", self.prefix));
        }
        if let Some(url) = self.urls.lock().unwrap_or_else(PoisonError::into_inner).get(&name) {
            return Ok(url.clone());
        }

        let output = self
            .client
            .get_queue_url()
            .queue_name(&name)
            .send()
            .await
            .map_err(|error| failure("find the URL of", &name, &error))?;
        let url = output
            .queue_url
            .ok_or_else(|| Error::msg(500, format!("SQS has no URL for the queue [{name}]")))?;
        self.urls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(name, url.clone());

        Ok(url)
    }

    /// Send a job's envelope to a queue, available after `delay`, in hops of at most 15 minutes.
    pub(crate) async fn send(&self, url: &str, mut envelope: Envelope, delay: Duration) -> Result<()> {
        let seconds = seconds(delay);
        envelope.available_at = if seconds > MAX_DELAY {
            unix_now().saturating_add(seconds)
        } else {
            0
        };
        let body = serde_json::to_string(&envelope)
            .map_err(|error| Error::msg(500, format!("A job couldn't be encoded for SQS: {error}")))?;

        self.client
            .send_message()
            .queue_url(url)
            .message_body(body)
            // Without a delay, the queue's own delay applies...
            .set_delay_seconds((seconds > 0).then(|| i32::try_from(seconds.min(MAX_DELAY)).unwrap_or(0)))
            .send()
            .await
            .map_err(|error| failure("send a job to", url, &error))?;

        Ok(())
    }

    /// Reserve the next message on a queue that's due, sending ahead the ones that aren't.
    async fn receive(self: &Arc<Self>, queue: &str) -> Result<Option<SqsJob>> {
        let url = self.url(queue).await?;
        loop {
            let output = self
                .client
                .receive_message()
                .queue_url(&url)
                .max_number_of_messages(1)
                .visibility_timeout(VISIBILITY)
                .wait_time_seconds(0)
                .message_system_attribute_names(MessageSystemAttributeName::ApproximateReceiveCount)
                .send()
                .await
                .map_err(|error| failure("receive a job from", &url, &error))?;
            let Some(message) = output.messages.and_then(|messages| messages.into_iter().next()) else {
                return Ok(None);
            };
            let receipt = message.receipt_handle.unwrap_or_default();
            let envelope = Envelope::read(message.body.unwrap_or_default());
            let received = message
                .attributes
                .as_ref()
                .and_then(|attributes| attributes.get(&MessageSystemAttributeName::ApproximateReceiveCount))
                .and_then(|count| count.parse().ok())
                .unwrap_or(1_u32)
                .max(1);

            let now = unix_now();
            if envelope.available_at > now {
                let wait = Duration::from_secs(envelope.available_at.saturating_sub(now).cast_unsigned());
                self.send(&url, envelope, wait).await?;
                self.delete(&url, &receipt).await?;
                continue;
            }

            return Ok(Some(SqsJob {
                sqs: Arc::clone(self),
                url,
                receipt,
                queue: queue.to_owned(),
                reserved: Reserved::new(envelope, received),
            }));
        }
    }

    /// Extend a reservation to the lease from now, returning whether the receipt is still valid.
    async fn renew(&self, url: &str, receipt: &str) -> Result<bool> {
        match self
            .client
            .change_message_visibility()
            .queue_url(url)
            .receipt_handle(receipt)
            .visibility_timeout(VISIBILITY)
            .send()
            .await
        {
            Ok(_) => Ok(true),
            Err(error) if is_lost(&error) => Ok(false),
            Err(error) => Err(failure("renew a job's reservation on", url, &error)),
        }
    }

    /// Delete a reserved message, returning whether the receipt was still valid.
    async fn delete(&self, url: &str, receipt: &str) -> Result<bool> {
        match self
            .client
            .delete_message()
            .queue_url(url)
            .receipt_handle(receipt)
            .send()
            .await
        {
            Ok(_) => Ok(true),
            Err(error) if is_lost(&error) => Ok(false),
            Err(error) => Err(failure("delete a job from", url, &error)),
        }
    }
}

/// The `sqs` driver.
pub(crate) struct SqsDriver(pub(crate) Arc<Sqs>);

impl Driver for SqsDriver {
    type Job = SqsJob;

    async fn push(&self, queue: &str, payload: String, delay: Duration) -> Result<()> {
        let url = self.0.url(queue).await?;

        self.0.send(&url, Envelope::new(payload), delay).await
    }

    async fn reserve(&self, queues: &[String]) -> Result<Option<SqsJob>> {
        for queue in queues {
            if let Some(job) = self.0.receive(queue).await? {
                return Ok(Some(job));
            }
        }

        Ok(None)
    }

    /// Purge the queue, returning how many messages SQS counted in it beforehand.
    async fn clear(&self, queue: &str) -> Result<u64> {
        let url = self.0.url(queue).await?;
        let attributes = self
            .0
            .client
            .get_queue_attributes()
            .queue_url(&url)
            .attribute_names(QueueAttributeName::ApproximateNumberOfMessages)
            .attribute_names(QueueAttributeName::ApproximateNumberOfMessagesDelayed)
            .attribute_names(QueueAttributeName::ApproximateNumberOfMessagesNotVisible)
            .send()
            .await
            .map_err(|error| failure("count the jobs on", &url, &error))?;
        let count = attributes
            .attributes
            .unwrap_or_default()
            .values()
            .filter_map(|count| count.parse::<u64>().ok())
            .sum();

        self.0
            .client
            .purge_queue()
            .queue_url(&url)
            .send()
            .await
            .map_err(|error| failure("purge", &url, &error))?;

        Ok(count)
    }
}

/// A message's job, with how many times it has run and failed in earlier messages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Envelope {
    pub(crate) payload: String,
    /// How many runs earlier messages carrying the job had.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub(crate) attempts: u32,
    /// How many of those runs failed.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub(crate) failures: u32,
    /// When the job becomes available, as a Unix timestamp, for a delay longer than SQS's.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub(crate) available_at: i64,
}

impl Envelope {
    pub(crate) const fn new(payload: String) -> Self {
        Self {
            payload,
            attempts: 0,
            failures: 0,
            available_at: 0,
        }
    }

    /// Read a message's body: an envelope, or a payload some other sender put on the queue.
    pub(crate) fn read(body: String) -> Self {
        serde_json::from_str(&body).unwrap_or_else(|_| Self::new(body))
    }
}

fn is_zero<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

/// A reserved message's counts, from its envelope and SQS's receive count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Reserved {
    pub(crate) payload: String,
    pub(crate) attempts: u32,
    pub(crate) failures: u32,
    pub(crate) abandoned: bool,
}

impl Reserved {
    /// A message received `received` times: each receive before this one lapsed unsettled, so
    /// counts as a failure.
    pub(crate) fn new(envelope: Envelope, received: u32) -> Self {
        let lapsed = received.saturating_sub(1);

        Self {
            payload: envelope.payload,
            attempts: envelope.attempts.saturating_add(received),
            failures: envelope.failures.saturating_add(lapsed),
            abandoned: lapsed > 0,
        }
    }

    /// The envelope a release sends, for the job's next message.
    pub(crate) fn released(&self, failures: u32) -> Envelope {
        Envelope {
            payload: self.payload.clone(),
            attempts: self.attempts,
            failures,
            available_at: 0,
        }
    }
}

/// A message reserved from SQS.
pub(crate) struct SqsJob {
    sqs: Arc<Sqs>,
    url: String,
    receipt: String,
    queue: String,
    reserved: Reserved,
}

impl SqsJob {
    /// The message's job, with its counts.
    pub(crate) const fn reserved(&self) -> &Reserved {
        &self.reserved
    }
}

impl ReservedJob for SqsJob {
    fn queue(&self) -> &str {
        &self.queue
    }

    fn payload(&self) -> &str {
        &self.reserved.payload
    }

    fn attempts(&self) -> u32 {
        self.reserved.attempts
    }

    fn failures(&self) -> u32 {
        self.reserved.failures
    }

    fn abandoned(&self) -> bool {
        self.reserved.abandoned
    }

    async fn renew(&self) -> Result<bool> {
        self.sqs.renew(&self.url, &self.receipt).await
    }

    async fn delete(&self) -> Result<bool> {
        self.sqs.delete(&self.url, &self.receipt).await
    }

    /// Check the reservation is still this worker's before sending the job's next message, so
    /// a job another worker took over isn't duplicated.
    async fn release(&self, delay: Duration, failures: u32) -> Result<bool> {
        if !self.sqs.renew(&self.url, &self.receipt).await? {
            return Ok(false);
        }

        self.sqs
            .send(&self.url, self.reserved.released(failures), delay)
            .await?;
        self.sqs.delete(&self.url, &self.receipt).await
    }
}

/// Whether SQS rejected a receipt because the message's reservation lapsed or it was deleted.
fn is_lost<E: ProvideErrorMetadata>(error: &E) -> bool {
    match error.code() {
        Some("ReceiptHandleIsInvalid" | "MessageNotInflight" | "AWS.SimpleQueueService.MessageNotInflight") => true,
        Some("InvalidParameterValue") => error.message().is_some_and(|message| message.contains("ReceiptHandle")),
        _ => false,
    }
}

/// An SQS request's error, naming what it tried and the queue.
fn failure<E>(action: &str, queue: &str, error: &E) -> Error
where
    E: ProvideErrorMetadata + std::error::Error + 'static,
{
    if matches!(
        error.code(),
        Some("AWS.SimpleQueueService.NonExistentQueue" | "QueueDoesNotExist")
    ) {
        return Error::msg(500, format!("The SQS queue [{queue}] doesn't exist"));
    }

    Error::msg(
        500,
        format!(
            "Couldn't {action} the SQS queue [{queue}]: {}",
            DisplayErrorContext(error)
        ),
    )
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
    fn receives_before_this_one_count_as_failures() {
        let envelope = Envelope {
            attempts: 3,
            failures: 1,
            ..Envelope::new("{}".into())
        };

        let first = Reserved::new(envelope.clone(), 1);
        assert_eq!((first.attempts, first.failures, first.abandoned), (4, 1, false));

        let lapsed = Reserved::new(envelope, 3);
        assert_eq!((lapsed.attempts, lapsed.failures, lapsed.abandoned), (6, 3, true));
        assert_eq!(
            lapsed.released(4),
            Envelope {
                payload: "{}".into(),
                attempts: 6,
                failures: 4,
                available_at: 0
            }
        );
    }

    #[test]
    fn bodies_that_arent_envelopes_are_payloads() {
        let envelope = Envelope::new(r#"{"job":"app::Job"}"#.into());
        let body = serde_json::to_string(&envelope).unwrap();

        assert_eq!(body, r#"{"payload":"{\"job\":\"app::Job\"}"}"#);
        assert_eq!(Envelope::read(body), envelope);
        assert_eq!(Envelope::read(r#"{"job":"app::Job"}"#.into()), envelope);
    }
}
