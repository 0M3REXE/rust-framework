//! The `sqs` driver: jobs in Amazon SQS queues.
//!
//! SQS can't change a message's body, and its receive count is approximate, so each message
//! carries the job's runs and failures in an envelope around its payload. A release sends a new
//! message with updated counts and deletes the old one. SQS's receive count then only says
//! whether a message's previous reservation lapsed. Messages wait at most 15 minutes, so a longer
//! delay is sent in hops of up to 15 minutes, with the time the job becomes available.
//!
//! A FIFO queue, whose name ends in `.fifo`, runs each message group's jobs one at a time, in
//! order, and can't delay a single message. A delayed job's message carries the time it becomes
//! available, and a worker that receives it early hides it until then, holding up its group.
//!
//! An SQS message holds at most 1 MiB. With overflow enabled, a larger payload goes into a cache
//! store, and the message carries its key.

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
use crate::cache::Repository;
use crate::config::queue::{SqsOverflow, SqsQueue};
use crate::{Error, Result};

/// The longest SQS delays a message, in seconds.
const MAX_DELAY: i64 = 15 * 60;

/// The longest SQS hides a received message, in seconds.
const MAX_VISIBILITY: i64 = 12 * 60 * 60;

/// The largest message body SQS accepts, in bytes.
const MAX_MESSAGE: usize = 1024 * 1024;

/// Where overflowing payloads are kept in the cache, before a unique ID.
const OVERFLOW_PREFIX: &str = "laravel:sqs-payloads:";

/// How long the cache keeps an overflowing payload whose job is never done with, such as one
/// on a purged queue.
const OVERFLOW_TTL: Duration = Duration::from_secs(365 * 24 * 60 * 60);

/// The reservation's length, as SQS's visibility timeout.
const VISIBILITY: i32 = LEASE.as_secs() as i32;

/// A connection to SQS, and how it names its queues.
pub(crate) struct Sqs {
    client: Client,
    prefix: String,
    suffix: String,
    overflow: Option<SqsOverflow>,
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
            overflow: config.overflow.clone(),
            urls: Mutex::default(),
        }
    }

    /// A queue's URL: the name itself when it's a URL, the prefix and the suffixed name, or the
    /// URL SQS has for the suffixed name. A FIFO queue's suffix goes before `.fifo`.
    pub(crate) async fn url(&self, queue: &str) -> Result<String> {
        if queue.starts_with("https://") || queue.starts_with("http://") {
            return Ok(queue.to_owned());
        }
        let name = match queue.strip_suffix(".fifo") {
            Some(name) => format!("{name}{}.fifo", self.suffix),
            None => format!("{queue}{}", self.suffix),
        };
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

    /// Send a job's envelope to a queue, available after `delay`. A standard queue delays it in
    /// hops of at most 15 minutes. A FIFO queue can't delay a message, so its envelope carries
    /// the time it's available, and it gets `deduplication_id` or a unique one.
    pub(crate) async fn send(
        &self,
        url: &str,
        mut envelope: Envelope,
        delay: Duration,
        deduplication_id: Option<&str>,
    ) -> Result<()> {
        let fifo = is_fifo(url);
        let seconds = seconds(delay);
        envelope.available_at = if seconds > MAX_DELAY || (fifo && seconds > 0) {
            unix_now().saturating_add(seconds)
        } else {
            0
        };
        let mut body = encode(&envelope)?;
        if body.len() > MAX_MESSAGE || self.overflow.as_ref().is_some_and(|overflow| overflow.always) {
            body = self.overflow(envelope.clone(), body.len()).await?;
        }
        let group = match &envelope.group {
            Some(group) => Some(group.clone()),
            None => fifo.then(|| url.rsplit('/').next().unwrap_or(url).to_owned()),
        };
        let deduplication_id = fifo.then(|| match deduplication_id {
            Some(id) => id.to_owned(),
            None => crate::str::uuid7().to_string(),
        });

        self.client
            .send_message()
            .queue_url(url)
            .message_body(body)
            // Without a delay, the queue's own delay applies...
            .set_delay_seconds((!fifo && seconds > 0).then(|| i32::try_from(seconds.min(MAX_DELAY)).unwrap_or(0)))
            .set_message_group_id(group)
            .set_message_deduplication_id(deduplication_id)
            .send()
            .await
            .map_err(|error| failure("send a job to", url, &error))?;

        Ok(())
    }

    /// Put an envelope's payload in the cache, returning the body of a message carrying its key.
    async fn overflow(&self, mut envelope: Envelope, size: usize) -> Result<String> {
        if envelope.cached {
            return encode(&envelope);
        }
        if self.overflow.is_none() {
            return Err(Error::msg(
                500,
                format!(
                    "The job is {size} bytes, more than an SQS message holds. Enable the connection's overflow to keep large payloads in the cache"
                ),
            ));
        }

        let key = format!("{OVERFLOW_PREFIX}{}", crate::str::uuid7());
        self.cache()?.put(&key, &envelope.payload, OVERFLOW_TTL).await?;
        envelope.payload = key;
        envelope.cached = true;

        encode(&envelope)
    }

    /// The cache store overflowing payloads are kept in.
    fn cache(&self) -> Result<Repository> {
        let manager = crate::cache::manager();
        match self.overflow.as_ref().and_then(|overflow| overflow.store.as_deref()) {
            Some(store) => manager.store(store),
            None => manager.default_store(),
        }
    }

    /// Read a received message: a job that's due, with its payload, or one that isn't due yet.
    pub(crate) async fn open(&self, url: &str, body: String, receives: Receives) -> Result<Opened> {
        let envelope = Envelope::read(body);
        let now = unix_now();
        if envelope.available_at > now {
            let wait = Duration::from_secs(envelope.available_at.saturating_sub(now).cast_unsigned());
            return Ok(Opened::Early { envelope, wait });
        }

        let early = if is_fifo(url) {
            receives.early(envelope.available_at)
        } else {
            0
        };
        let mut reserved = Reserved::new(envelope, receives.count.saturating_sub(early).max(1));
        if let Some(key) = &reserved.cached {
            reserved.payload = self.cache()?.get::<String>(key).await?.unwrap_or_else(|| {
                tracing::warn!(target: "laravel::queue", key, "A queued job's payload is missing from the cache");
                String::new()
            });
        }

        Ok(Opened::Due(reserved))
    }

    /// Forget a job's payload once the job is done with, if it was in the cache.
    pub(crate) async fn forget(&self, reserved: &Reserved) {
        let Some(key) = &reserved.cached else {
            return;
        };
        let forgotten = async { self.cache()?.forget(key).await }.await;
        if let Err(error) = forgotten {
            tracing::warn!(target: "laravel::queue", key, %error, "A finished job's payload couldn't be removed from the cache");
        }
    }

    /// Reserve the next message on a queue that's due, putting off the ones that aren't.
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
                .message_system_attribute_names(MessageSystemAttributeName::ApproximateFirstReceiveTimestamp)
                .send()
                .await
                .map_err(|error| failure("receive a job from", &url, &error))?;
            let Some(message) = output.messages.and_then(|messages| messages.into_iter().next()) else {
                return Ok(None);
            };
            let receipt = message.receipt_handle.unwrap_or_default();
            let attribute = |name| message.attributes.as_ref().and_then(|attributes| attributes.get(&name));
            let receives = Receives {
                count: attribute(MessageSystemAttributeName::ApproximateReceiveCount)
                    .and_then(|count| count.parse().ok())
                    .unwrap_or(1),
                first_at: attribute(MessageSystemAttributeName::ApproximateFirstReceiveTimestamp)
                    .and_then(|time| time.parse::<i64>().ok())
                    .map(|milliseconds| milliseconds / 1000),
            };

            match self.open(&url, message.body.unwrap_or_default(), receives).await? {
                Opened::Due(reserved) => {
                    return Ok(Some(SqsJob {
                        sqs: Arc::clone(self),
                        url,
                        receipt,
                        queue: queue.to_owned(),
                        reserved,
                    }));
                }
                Opened::Early { wait, .. } if is_fifo(&url) => {
                    self.hide(&url, &receipt, wait).await?;
                }
                Opened::Early { envelope, wait } => {
                    self.send(&url, envelope, wait, None).await?;
                    self.delete(&url, &receipt).await?;
                }
            }
        }
    }

    /// Hide a FIFO queue's message that isn't due yet until it is, or for SQS's longest, 12 hours.
    async fn hide(&self, url: &str, receipt: &str, wait: Duration) -> Result<()> {
        self.client
            .change_message_visibility()
            .queue_url(url)
            .receipt_handle(receipt)
            .visibility_timeout(hidden_for(wait))
            .send()
            .await
            .map_err(|error| failure("put off a job on", url, &error))?;

        Ok(())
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
        let grouping = serde_json::from_str::<Grouping>(&payload).unwrap_or_default();
        let envelope = Envelope {
            group: grouping.group,
            ..Envelope::new(payload)
        };

        self.0
            .send(&url, envelope, delay, grouping.deduplication_id.as_deref())
            .await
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

/// The message group and deduplication ID a dispatch gave its job, from the job's payload.
#[derive(Deserialize, Default)]
struct Grouping {
    #[serde(default)]
    group: Option<String>,
    #[serde(default)]
    deduplication_id: Option<String>,
}

/// A message's job, with how many times it has run and failed in earlier messages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Envelope {
    /// The job's payload, or its key in the cache when `cached`.
    pub(crate) payload: String,
    /// Whether the payload was too large for SQS, so went into the cache.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub(crate) cached: bool,
    /// The message group the job's messages join.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) group: Option<String>,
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
            cached: false,
            group: None,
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

/// How many times SQS handed out a message, and when it first did, as a Unix timestamp.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Receives {
    pub(crate) count: u32,
    pub(crate) first_at: Option<i64>,
}

impl Receives {
    /// How many of the receives were before a FIFO queue's job was due, each hiding the message
    /// for up to 12 hours. Without the first receive's time, every earlier receive counts as one,
    /// so no failure is counted that didn't happen.
    pub(crate) fn early(self, available_at: i64) -> u32 {
        let earlier = self.count.saturating_sub(1);
        if available_at == 0 {
            return 0;
        }

        let early = match self.first_at {
            Some(first_at) if first_at < available_at => u32::try_from(
                (available_at - first_at)
                    .unsigned_abs()
                    .div_ceil(MAX_VISIBILITY.unsigned_abs()),
            )
            .unwrap_or(u32::MAX),
            Some(_) => 0,
            None => earlier,
        };

        early.min(earlier)
    }
}

/// What a received message holds: a job that's due, or one to put off until it is.
pub(crate) enum Opened {
    Due(Reserved),
    Early { envelope: Envelope, wait: Duration },
}

/// A reserved message's counts, from its envelope and SQS's receive count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Reserved {
    pub(crate) payload: String,
    /// The payload's key in the cache, when it was too large for SQS.
    pub(crate) cached: Option<String>,
    pub(crate) group: Option<String>,
    pub(crate) attempts: u32,
    pub(crate) failures: u32,
    pub(crate) abandoned: bool,
}

impl Reserved {
    /// A message received `received` times: each receive before this one lapsed unsettled, so
    /// counts as a failure.
    pub(crate) fn new(envelope: Envelope, received: u32) -> Self {
        let lapsed = received.saturating_sub(1);
        let (payload, cached) = if envelope.cached {
            (String::new(), Some(envelope.payload))
        } else {
            (envelope.payload, None)
        };

        Self {
            payload,
            cached,
            group: envelope.group,
            attempts: envelope.attempts.saturating_add(received),
            failures: envelope.failures.saturating_add(lapsed),
            abandoned: lapsed > 0,
        }
    }

    /// The envelope a release sends, for the job's next message.
    pub(crate) fn released(&self, failures: u32) -> Envelope {
        Envelope {
            payload: self.cached.clone().unwrap_or_else(|| self.payload.clone()),
            cached: self.cached.is_some(),
            group: self.group.clone(),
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
        let deleted = self.sqs.delete(&self.url, &self.receipt).await?;
        if deleted {
            self.sqs.forget(&self.reserved).await;
        }

        Ok(deleted)
    }

    /// Check the reservation is still this worker's before sending the job's next message, so
    /// a job another worker took over isn't duplicated.
    async fn release(&self, delay: Duration, failures: u32) -> Result<bool> {
        if !self.sqs.renew(&self.url, &self.receipt).await? {
            return Ok(false);
        }

        self.sqs
            .send(&self.url, self.reserved.released(failures), delay, None)
            .await?;
        self.sqs.delete(&self.url, &self.receipt).await
    }
}

/// Whether a queue's URL names a FIFO queue.
pub(crate) fn is_fifo(url: &str) -> bool {
    url.ends_with(".fifo")
}

/// How long to hide a message that's due after `wait`, in whole seconds SQS accepts.
pub(crate) fn hidden_for(wait: Duration) -> i32 {
    i32::try_from(seconds(wait).clamp(1, MAX_VISIBILITY)).unwrap_or(1)
}

fn encode(envelope: &Envelope) -> Result<String> {
    serde_json::to_string(envelope)
        .map_err(|error| Error::msg(500, format!("A job couldn't be encoded for SQS: {error}")))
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
                attempts: 6,
                failures: 4,
                ..Envelope::new("{}".into())
            }
        );
    }

    #[test]
    fn released_jobs_keep_their_group_and_cached_payload() {
        let envelope = Envelope {
            cached: true,
            group: Some("user-7".into()),
            ..Envelope::new("laravel:sqs-payloads:a1".into())
        };
        let mut reserved = Reserved::new(envelope.clone(), 1);
        assert_eq!(reserved.cached.as_deref(), Some("laravel:sqs-payloads:a1"));
        reserved.payload = "{\"large\":true}".into();

        assert_eq!(
            reserved.released(1),
            Envelope {
                attempts: 1,
                failures: 1,
                ..envelope
            }
        );
    }

    #[test]
    fn receives_before_a_fifo_job_was_due_arent_failures() {
        let available_at = 1_000_000;
        let receives = |count, first_at| Receives { count, first_at };

        // Received once early and hidden until due, then received again...
        assert_eq!(receives(2, Some(available_at - 600)).early(available_at), 1);
        // ...and once more after its worker stopped.
        assert_eq!(receives(3, Some(available_at - 600)).early(available_at), 1);
        // Hidden twice, 12 hours at a time, for a delay of a day...
        assert_eq!(receives(3, Some(available_at - 24 * 60 * 60)).early(available_at), 2);
        // ...and never received before it was due.
        assert_eq!(receives(2, Some(available_at)).early(available_at), 0);
        assert_eq!(receives(2, Some(available_at - 600)).early(0), 0);
        // Without the first receive's time, no receive counts as a failure.
        assert_eq!(receives(3, None).early(available_at), 2);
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
