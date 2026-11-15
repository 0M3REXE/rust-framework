use std::time::{Duration, SystemTime};

use jiff::{SignedDuration, Span, Timestamp, Zoned};

use crate::clock::system_now;

/// A point in time, given as a span from now or as the time itself. A queued job's delay and a
/// temporary URL's expiration take one.
///
/// Spans such as `10.minutes()`, durations, timestamps and `Zoned` times convert into one. Calendar
/// units count from [`laravel::now()`](crate::now) in UTC. A span counts from when the framework
/// uses it, such as when the job is pushed, and a negative span counts as zero.
///
/// ```no_run
/// # mod invoices { pub async fn download() {} }
/// use laravel::time::ToSpan;
///
/// # fn handler() -> laravel::Result<()> {
/// let url = laravel::url::temporary_signed_route(invoices::download, 30.minutes(), 1)?;
/// let url = laravel::url::temporary_signed_route(invoices::download, laravel::now().end_of_day()?, 1)?;
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Moment(Kind);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    After(Duration),
    At(Timestamp),
}

impl Moment {
    /// How long from now until the moment, or zero once it has passed.
    pub(crate) fn remaining(self) -> Duration {
        match self.0 {
            Kind::After(duration) => duration,
            Kind::At(time) => {
                let now = Timestamp::try_from(system_now()).unwrap_or(Timestamp::UNIX_EPOCH);

                Duration::try_from(time.duration_since(now)).unwrap_or(Duration::ZERO)
            }
        }
    }

    /// The time of the moment, counting a span from now.
    pub(crate) fn time(self) -> SystemTime {
        match self.0 {
            Kind::After(duration) => system_now()
                .checked_add(duration)
                .unwrap_or_else(|| Timestamp::MAX.into()),
            Kind::At(time) => time.into(),
        }
    }
}

impl From<Span> for Moment {
    fn from(span: Span) -> Self {
        Self(Kind::After(crate::clock::exact_duration(span)))
    }
}

impl From<SignedDuration> for Moment {
    fn from(duration: SignedDuration) -> Self {
        Self(Kind::After(Duration::try_from(duration).unwrap_or(Duration::ZERO)))
    }
}

impl From<Duration> for Moment {
    fn from(duration: Duration) -> Self {
        Self(Kind::After(duration))
    }
}

impl From<crate::time::ExactDuration> for Moment {
    fn from(duration: crate::time::ExactDuration) -> Self {
        Self(Kind::After(duration.into()))
    }
}

impl From<Timestamp> for Moment {
    fn from(time: Timestamp) -> Self {
        Self(Kind::At(time))
    }
}

impl From<Zoned> for Moment {
    fn from(time: Zoned) -> Self {
        Self(Kind::At(time.timestamp()))
    }
}

impl From<&Zoned> for Moment {
    fn from(time: &Zoned) -> Self {
        Self(Kind::At(time.timestamp()))
    }
}
