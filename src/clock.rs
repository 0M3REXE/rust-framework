//! The current time, which tests can move: PHP Laravel's `now()` and its
//! `travel` helpers.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::context::Context;

/// The current time, as the application sees it: the system's, unless a test
/// has [traveled](crate::Application::travel) to another. Laravel Omega reads
/// the time through it, for signed URLs and sessions, and your code may too,
/// so tests can move it rather than wait.
///
/// ```
/// fn is_past(deadline: std::time::SystemTime) -> bool {
///     laravel::now() > deadline
/// }
/// ```
///
/// Outside the application, such as in a task spawned without its
/// [`Context`], it's the system's time.
pub fn now() -> SystemTime {
    Context::current().map_or_else(SystemTime::now, |context| context.clock().now())
}

/// An application's clock: the system's, or a time a test stopped it at.
#[derive(Debug, Default)]
pub(crate) struct Clock {
    /// Nanoseconds since the Unix epoch, or `0` for the system's time. An
    /// atomic, rather than a lock, since every request reads it.
    stopped_at: AtomicU64,
}

impl Clock {
    pub(crate) fn now(&self) -> SystemTime {
        match self.stopped_at.load(Ordering::Relaxed) {
            0 => SystemTime::now(),
            nanos => UNIX_EPOCH + Duration::from_nanos(nanos),
        }
    }

    /// Stop the clock at a time, or start it again with `None`.
    ///
    /// # Panics
    ///
    /// Panics for a time before 1970, or after 2554.
    #[track_caller]
    pub(crate) fn stop_at(&self, time: Option<SystemTime>) {
        // A `match`, not `map_or`: a panic in a closure reports the
        // closure's location, not the caller's.
        let since_epoch = time.map(|time| {
            time.duration_since(UNIX_EPOCH)
                .map(|since| u64::try_from(since.as_nanos()))
        });
        let nanos = match since_epoch {
            None => 0,
            Some(Ok(Ok(nanos))) if nanos > 0 => nanos,
            Some(_) => panic!("tests can only travel to times between 1970 and 2554"),
        };

        self.stopped_at.store(nanos, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clock_is_the_systems_until_its_stopped() {
        let clock = Clock::default();
        let before = SystemTime::now();
        assert!(clock.now() >= before);

        let stopped = UNIX_EPOCH + Duration::from_secs(1_000_000);
        clock.stop_at(Some(stopped));
        assert_eq!(clock.now(), stopped);

        clock.stop_at(None);
        assert!(clock.now() >= before);
    }

    #[test]
    fn outside_the_application_its_the_systems_time() {
        let before = SystemTime::now();

        assert!(now() >= before);
    }
}
