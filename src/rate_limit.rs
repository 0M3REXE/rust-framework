//! Rate limiting: a number of attempts allowed within a span of time, counted in the default cache
//! store.
//!
//! ```no_run
//! use laravel::rate_limit::{self, Limit};
//!
//! # async fn send(user_id: u64) -> laravel::Result<()> {
//! let quota = rate_limit::attempt(&format!("messages:{user_id}"), Limit::per_minute(5)).await??;
//! # Ok(()) }
//! ```
//!
//! Limits use a sliding window. A key's count in the previous window weighs less as the current
//! window goes on, so attempts become available again one at a time, not all at once. To limit
//! requests to a route, use the [`Throttle`](crate::http::middleware::Throttle) middleware.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use http::{HeaderMap, HeaderValue};
use jiff::ZonedArithmetic;
use sha2::{Digest, Sha256};

use crate::Result;
use crate::cache;
use crate::exceptions::Status;
use crate::time::ExactDuration;

/// A number of attempts allowed within a span of time, such as 60 a minute.
///
/// ```
/// use laravel::rate_limit::Limit;
/// use laravel::time::ToSpan;
///
/// const LOGIN: Limit = Limit::per_minute(5);
///
/// let exports = Limit::per(100, 5.minutes());
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Limit {
    max: u32,
    millis: u64,
}

impl Limit {
    /// `max` attempts a second.
    ///
    /// # Panics
    ///
    /// Panics when `max` is zero.
    #[must_use]
    #[track_caller]
    pub const fn per_second(max: u32) -> Self {
        Self::new(max, 1_000)
    }

    /// `max` attempts a minute.
    ///
    /// # Panics
    ///
    /// Panics when `max` is zero.
    #[must_use]
    #[track_caller]
    pub const fn per_minute(max: u32) -> Self {
        Self::new(max, 60 * 1_000)
    }

    /// `max` attempts an hour.
    ///
    /// # Panics
    ///
    /// Panics when `max` is zero.
    #[must_use]
    #[track_caller]
    pub const fn per_hour(max: u32) -> Self {
        Self::new(max, 60 * 60 * 1_000)
    }

    /// `max` attempts a day.
    ///
    /// # Panics
    ///
    /// Panics when `max` is zero.
    #[must_use]
    #[track_caller]
    pub const fn per_day(max: u32) -> Self {
        Self::new(max, 24 * 60 * 60 * 1_000)
    }

    /// `max` attempts within a span, such as `5.minutes()`.
    ///
    /// # Panics
    ///
    /// Panics when `max` is zero, or the span is shorter than a millisecond.
    #[must_use]
    #[track_caller]
    pub fn per(max: u32, span: impl Into<ZonedArithmetic>) -> Self {
        let millis = crate::clock::exact_duration(span).as_millis();

        Self::new(max, u64::try_from(millis).unwrap_or(u64::MAX))
    }

    #[track_caller]
    const fn new(max: u32, millis: u64) -> Self {
        assert!(max > 0, "a rate limit must allow at least one attempt");
        assert!(millis > 0, "a rate limit's span must be at least a millisecond");

        Self { max, millis }
    }

    pub(crate) const fn max(self) -> u32 {
        self.max
    }

    pub(crate) const fn millis(self) -> u64 {
        self.millis
    }
}

/// What's left of a [`Limit`] after an attempt within it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quota {
    limit: u32,
    remaining: u32,
}

impl Quota {
    /// The number of attempts the limit allows.
    #[must_use]
    pub const fn limit(&self) -> u32 {
        self.limit
    }

    /// The number of attempts left now.
    #[must_use]
    pub const fn remaining(&self) -> u32 {
        self.remaining
    }
}

/// An attempt over a [`Limit`]. As an error, it responds with a `429 Too Many Requests` and the
/// `Retry-After`, `X-RateLimit-Limit`, `X-RateLimit-Remaining`, and `X-RateLimit-Reset` headers.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Status)]
#[error("Too Many Attempts.")]
#[status(429)]
pub struct TooManyAttempts {
    limit: u32,
    retry_after: Duration,
}

impl TooManyAttempts {
    /// The number of attempts the limit allows.
    #[must_use]
    pub const fn limit(&self) -> u32 {
        self.limit
    }

    /// How long until the limit allows the next attempt.
    #[must_use]
    pub fn retry_after(&self) -> ExactDuration {
        self.retry_after.into()
    }

    /// The headers of the error's response.
    pub(crate) fn headers(&self) -> HeaderMap {
        let seconds = self.retry_after.as_millis().div_ceil(1_000).max(1);
        let now = crate::clock::system_now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let reset = now.as_secs() + u64::try_from(seconds).unwrap_or(u64::MAX);

        let mut headers = HeaderMap::new();
        headers.insert(
            http::header::RETRY_AFTER,
            HeaderValue::from(u64::try_from(seconds).unwrap_or(u64::MAX)),
        );
        headers.insert("x-ratelimit-limit", HeaderValue::from(self.limit));
        headers.insert("x-ratelimit-remaining", HeaderValue::from(0));
        headers.insert("x-ratelimit-reset", HeaderValue::from(reset));
        headers
    }
}

/// Count an attempt for the key, and say whether it was within the limit. An attempt over the
/// limit doesn't count, so retrying doesn't make the wait longer. In a handler, `??` turns an
/// attempt over the limit into a `429`:
///
/// ```no_run
/// use laravel::rate_limit::{self, Limit};
///
/// # async fn store() -> laravel::Result<&'static str> {
/// rate_limit::attempt("imports", Limit::per_hour(10)).await??;
/// # Ok("") }
/// ```
///
/// # Errors
///
/// Fails when the cache store can't be read or written.
///
/// # Panics
///
/// Panics outside an application context.
pub async fn attempt(key: &str, limit: Limit) -> Result<Result<Quota, TooManyAttempts>> {
    Ok(Window::new(key, limit).attempt().await?.map(|(quota, _)| quota))
}

/// Say whether an attempt for the key would be within the limit, without counting one. Count the
/// attempt later with [`hit`], such as only when a login fails.
///
/// # Errors
///
/// Fails when the cache store can't be read.
///
/// # Panics
///
/// Panics outside an application context.
pub async fn check(key: &str, limit: Limit) -> Result<Result<Quota, TooManyAttempts>> {
    let window = Window::new(key, limit);
    let (previous, current) = window.counts().await?;

    if window.allows(previous, current + 1) {
        Ok(Ok(window.quota(previous, current)))
    } else {
        Ok(Err(window.too_many(previous, current)))
    }
}

/// Count an attempt for the key, whether or not it's within the limit.
///
/// # Errors
///
/// Fails when the cache store can't be written.
///
/// # Panics
///
/// Panics outside an application context.
pub async fn hit(key: &str, limit: Limit) -> Result<()> {
    let window = Window::new(key, limit);
    cache::increment_or_add(&window.current, 1, window.ttl()).await?;

    Ok(())
}

/// Forget the key's attempts, such as after a successful login.
///
/// # Errors
///
/// Fails when the cache store can't be written.
///
/// # Panics
///
/// Panics outside an application context.
pub async fn clear(key: &str, limit: Limit) -> Result<()> {
    let window = Window::new(key, limit);
    cache::forget(&window.current).await?;
    cache::forget(&window.previous).await?;

    Ok(())
}

/// A key's current and previous windows of a limit, at the current time.
///
/// Each window has its own counter in the cache, keyed by the window's number. A key's windows
/// are offset by a phase from the key's hash, so the windows of different keys end at different
/// times.
pub(crate) struct Window {
    limit: Limit,
    current: String,
    previous: String,
    /// How far into the current window the current time is, in milliseconds.
    elapsed: u64,
}

impl Window {
    pub(crate) fn new(key: &str, limit: Limit) -> Self {
        let hash = Sha256::digest(key.as_bytes());
        let span = limit.millis;
        let phase = u64::from_be_bytes(hash[..8].try_into().expect("a SHA-256 hash has 8 bytes")) % span;
        let now = crate::clock::system_now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let shifted = u64::try_from(now).unwrap_or(u64::MAX).saturating_add(phase);
        let number = shifted / span;
        let id = hex::encode(&hash[..16]);

        Self {
            limit,
            current: format!("rate_limit:{id}:{}/{span}:{number}", limit.max),
            previous: format!("rate_limit:{id}:{}/{span}:{}", limit.max, number.wrapping_sub(1)),
            elapsed: shifted % span,
        }
    }

    /// Count an attempt, and take it back when it's over the limit. Returns the window, so the
    /// caller can take back the attempt too.
    pub(crate) async fn attempt(self) -> Result<Result<(Quota, Self), TooManyAttempts>> {
        let previous = count(&self.previous).await?;
        let current = cache::increment_or_add(&self.current, 1, self.ttl()).await?;
        let current = u64::try_from(current).unwrap_or(0);

        if self.allows(previous, current) {
            return Ok(Ok((self.quota(previous, current), self)));
        }

        self.take_back().await?;

        Ok(Err(self.too_many(previous, current.saturating_sub(1))))
    }

    pub(crate) async fn take_back(&self) -> Result<()> {
        cache::decrement(&self.current, 1).await?;

        Ok(())
    }

    async fn counts(&self) -> Result<(u64, u64)> {
        Ok((count(&self.previous).await?, count(&self.current).await?))
    }

    /// The counter lives through the next window, where it's the previous window's count.
    fn ttl(&self) -> Duration {
        Duration::from_millis(self.limit.millis.saturating_mul(2) - self.elapsed)
    }

    /// The attempts counted within the last span, in attempt-milliseconds: the current window's
    /// count, and the previous window's count weighted by how much of it the span still covers.
    fn used(&self, previous: u64, current: u64) -> u128 {
        let span = u128::from(self.limit.millis);

        u128::from(current) * span + u128::from(previous) * (span - u128::from(self.elapsed))
    }

    fn allows(&self, previous: u64, current: u64) -> bool {
        self.used(previous, current) <= u128::from(self.limit.max) * u128::from(self.limit.millis)
    }

    fn quota(&self, previous: u64, current: u64) -> Quota {
        let span = u128::from(self.limit.millis);
        let left = (u128::from(self.limit.max) * span).saturating_sub(self.used(previous, current)) / span;

        Quota {
            limit: self.limit.max,
            remaining: u32::try_from(left).unwrap_or(u32::MAX),
        }
    }

    fn too_many(&self, previous: u64, current: u64) -> TooManyAttempts {
        TooManyAttempts {
            limit: self.limit.max,
            retry_after: Duration::from_millis(self.retry_after(previous, current).max(1)),
        }
    }

    /// The milliseconds until one more attempt is within the limit, if no other attempt counts
    /// first. `current` is the current window's count without the rejected attempt.
    fn retry_after(&self, previous: u64, current: u64) -> u64 {
        let span = u128::from(self.limit.millis);
        let elapsed = u128::from(self.elapsed);
        let max = u128::from(self.limit.max);
        let (previous, current) = (u128::from(previous), u128::from(current));

        // Later in this window, once the previous window's attempts weigh little enough...
        if current < max && previous > 0 {
            let from = span.saturating_sub((max - current - 1) * span / previous);
            if from < span {
                return u64::try_from(from.saturating_sub(elapsed)).unwrap_or(u64::MAX);
            }
        }

        // Or in the next window, where this window's attempts are the previous window's...
        let from = match current {
            0 => 0,
            _ => span.saturating_sub((max - 1) * span / current),
        };

        u64::try_from(span - elapsed + from).unwrap_or(u64::MAX)
    }
}

async fn count(key: &str) -> Result<u64> {
    Ok(cache::get::<i64>(key)
        .await?
        .map_or(0, |count| u64::try_from(count).unwrap_or(0)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(max: u32, millis: u64, elapsed: u64) -> Window {
        Window {
            limit: Limit::new(max, millis),
            current: String::new(),
            previous: String::new(),
            elapsed,
        }
    }

    #[test]
    fn the_previous_window_weighs_less_as_the_current_one_goes_on() {
        // 60 attempts last minute, 15 seconds into this one: 45 of them still count...
        let window = window(60, 60_000, 15_000);

        assert!(window.allows(60, 15));
        assert!(!window.allows(60, 16));
        assert_eq!(window.quota(60, 10).remaining, 5);
    }

    #[test]
    fn a_full_window_waits_for_its_attempts_to_age_one_at_a_time() {
        // 60 attempts at the start of this minute: the next is allowed a second into the next...
        assert_eq!(window(60, 60_000, 0).retry_after(0, 60), 61_000);

        // 30 attempts last minute and 45 this one, 10 seconds in: the previous window's weight
        // falls below 14 attempts at 32 seconds...
        let rejected = window(60, 60_000, 10_000);
        assert!(!rejected.allows(30, 46));
        assert_eq!(rejected.retry_after(30, 45), 22_000);
        assert!(window(60, 60_000, 32_000).allows(30, 46));
        assert!(!window(60, 60_000, 31_999).allows(30, 46));
    }

    #[test]
    fn the_windows_of_different_keys_end_at_different_times() {
        let first = Window::new("first", Limit::per_minute(1));
        let second = Window::new("second", Limit::per_minute(1));

        assert_ne!(first.elapsed, second.elapsed);
        assert!(first.current.starts_with("rate_limit:"));
        assert!(first.current.contains(":1/60000:"));
    }
}
