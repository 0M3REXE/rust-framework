//! Debounced jobs: of the dispatches of a job with the same debounce ID, only the latest runs.
//!
//! Each dispatch writes its job's ID to the default cache store, under a key made of the job's
//! name and debounce ID, and is delayed by the job's `debounce_for`. When a job comes to run and
//! the key names another job, a later dispatch replaced it, so it ends without running. A key the
//! cache lost lets every job run, so a debounced job runs too often rather than not at all.

use std::time::Duration;

use super::JobId;
use super::job::Registered;
use super::payload::{Payload, unix_now};
use crate::Error;
use crate::cache::Repository;

/// How long the cache keeps a debounce ID at least. It outlasts the job's `debounce_for` ten times
/// over, and the start of a wait outlasts `max_wait`.
const MIN_TTL: Duration = Duration::from_secs(5 * 60);

/// The cache keys of one debounce ID: the latest dispatch's job ID, and when the first dispatch
/// still waiting under `max_wait` was made.
struct Keys {
    latest: String,
    waiting_since: String,
}

impl Keys {
    fn new(job: &str, id: &str) -> Self {
        Self {
            latest: format!("laravel:debounce:{job}:{id}"),
            waiting_since: format!("laravel:debounce-wait:{job}:{id}"),
        }
    }

    fn of(payload: &Payload) -> Option<Self> {
        payload.debounce_id.as_deref().map(|id| Self::new(&payload.job, id))
    }
}

/// A dispatch's claim on its debounce ID, as the latest dispatch.
pub(super) struct Claim {
    latest: String,
    id: JobId,
}

impl Claim {
    /// Give the claim up when the job wasn't pushed, so the job it replaced runs after all.
    pub(super) async fn release(self) {
        let released = async {
            let store = store()?;
            if store.get::<JobId>(&self.latest).await? == Some(self.id) {
                store.forget(&self.latest).await?;
            }
            Ok::<_, Error>(())
        };

        if let Err(error) = released.await {
            cache_failed(&error);
        }
    }
}

/// Make the dispatch the latest of its debounce ID, and return the delay to push it with: the one
/// the dispatch chose, or else the job's `debounce_for`, or none once its `max_wait` has passed.
/// A dispatch that ends a `max_wait` leaves the debounce, so a later dispatch can't replace it.
///
/// # Errors
///
/// Fails when the cache can't be written.
pub(super) async fn claim(payload: &mut Payload, delay: Option<Duration>) -> crate::Result<(Duration, Option<Claim>)> {
    let options = Registered::find(&payload.job)
        .map(|registered| registered.options())
        .unwrap_or_default();
    let (Some(keys), Some(debounce_for)) = (Keys::of(payload), options.debounce_for) else {
        return Ok((delay.unwrap_or_default(), None));
    };
    let ttl = debounce_for.saturating_mul(10).max(MIN_TTL);
    let store = store()?;

    store.put(&keys.latest, payload.id, ttl).await?;
    let waited = match options.max_wait {
        Some(max_wait) => waited(&store, &keys, max_wait, ttl.max(max_wait.saturating_add(debounce_for))).await?,
        None => false,
    };
    if waited {
        payload.debounce_id = None;
    }
    let claim = Claim {
        latest: keys.latest,
        id: payload.id,
    };

    Ok((
        delay.unwrap_or(if waited { Duration::ZERO } else { debounce_for }),
        Some(claim),
    ))
}

/// Whether the first dispatch still waiting has waited `max_wait`. The first dispatch of a wait
/// starts it, and one that ends it lets the next dispatch start another.
async fn waited(store: &Repository, keys: &Keys, max_wait: Duration, ttl: Duration) -> crate::Result<bool> {
    let now = unix_now();
    if store.add(&keys.waiting_since, now, ttl).await? {
        return Ok(false);
    }
    let Some(since) = store.get::<i64>(&keys.waiting_since).await? else {
        return Ok(false);
    };
    if now.saturating_sub(since) < i64::try_from(max_wait.as_secs()).unwrap_or(i64::MAX) {
        return Ok(false);
    }

    store.forget(&keys.waiting_since).await?;
    Ok(true)
}

/// Whether a later dispatch with the same debounce ID replaced this job. A job whose key the cache
/// lost, or can't read, isn't replaced.
pub(super) async fn superseded(payload: &Payload) -> bool {
    let Some(keys) = Keys::of(payload) else {
        return false;
    };
    let latest = async { store()?.get::<JobId>(&keys.latest).await };

    match latest.await {
        Ok(latest) => latest.is_some_and(|latest| latest != payload.id),
        Err(error) => {
            cache_failed(&error);
            false
        }
    }
}

/// The job is about to run `handle`, past its middleware, so the next dispatch starts a new
/// `max_wait`.
pub(super) async fn running(job: &str, id: &str) {
    let forgotten = async { store()?.forget(&Keys::new(job, id).waiting_since).await };
    if let Err(error) = forgotten.await {
        cache_failed(&error);
    }
}

fn store() -> crate::Result<Repository> {
    crate::cache::manager().default_store()
}

fn cache_failed(error: &Error) {
    tracing::warn!(target: "laravel::queue", %error, "A debounced job couldn't be checked in the cache");
}
