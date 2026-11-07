use jiff::civil::{self, Date, DateTime};
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};

const DAY: i64 = 86_400;

/// A moment read in one timezone, with the wall-clock arithmetic the cron search uses.
///
/// Instant steps, such as [`shift`](Self::shift), move the moment itself. Wall-clock steps, such
/// as [`set_time`](Self::set_time), set local fields and then pick an instant for them: a skipped
/// time moves forward by the gap, and a repeated time keeps the side of the change the moment was
/// on before the step.
#[derive(Clone, Debug)]
pub(super) struct WallClock {
    timestamp: Timestamp,
    timezone: TimeZone,
}

impl WallClock {
    pub(super) const fn new(timestamp: Timestamp, timezone: TimeZone) -> Self {
        Self { timestamp, timezone }
    }

    pub(super) const fn timestamp(&self) -> Timestamp {
        self.timestamp
    }

    pub(super) const fn timezone(&self) -> &TimeZone {
        &self.timezone
    }

    pub(super) fn local(&self) -> DateTime {
        self.timezone.to_datetime(self.timestamp)
    }

    pub(super) fn offset(&self) -> i64 {
        i64::from(self.timezone.to_offset(self.timestamp).seconds())
    }

    pub(super) fn is_dst(&self) -> bool {
        self.timezone.to_offset_info(self.timestamp).dst().is_dst()
    }

    pub(super) fn hour(&self) -> i64 {
        i64::from(self.local().hour())
    }

    pub(super) fn minute(&self) -> i64 {
        i64::from(self.local().minute())
    }

    /// Move the moment by a number of seconds, whatever the wall clock does.
    pub(super) fn shift(&mut self, seconds: i64) {
        self.timestamp = self
            .timestamp
            .checked_add(seconds.seconds())
            .expect("scheduler times stay in range");
    }

    /// Set the local time of day, with zero seconds.
    pub(super) fn set_time(&mut self, hour: i64, minute: i64) {
        self.set_local(self.local().date(), hour, minute, 0, 0);
    }

    /// Set the local time of day, letting each field overflow into the next.
    pub(super) fn set_local(&mut self, date: Date, hour: i64, minute: i64, second: i64, microsecond: i64) {
        let seconds = hour * 3_600 + minute * 60 + second + microsecond.div_euclid(1_000_000);
        let date = add_days(date, seconds.div_euclid(DAY));
        let local = date.to_datetime(time_of_day(seconds.rem_euclid(DAY), microsecond.rem_euclid(1_000_000)));
        self.timestamp = resolve(&self.timezone, local, Some(self.is_dst()));
    }

    /// Set the local seconds and microseconds that `fields` picks from the current local time.
    pub(super) fn set_fields(&mut self, fields: impl FnOnce(DateTime) -> (i64, i64)) {
        let local = self.local();
        let (second, microsecond) = fields(local);
        self.set_local(
            local.date(),
            local.hour().into(),
            local.minute().into(),
            second,
            microsecond,
        );
    }

    /// Move the local date by whole days, keeping the local time of day.
    pub(super) fn add_days(&mut self, days: i64) {
        let local = self.local();
        self.set_date(add_days(local.date(), days));
    }

    /// Move to the first day of the next month, keeping the local time of day.
    pub(super) fn first_day_of_next_month(&mut self) {
        let date = self.local().date().first_of_month();
        self.set_date(date.checked_add(1.month()).expect("scheduler dates stay in range"));
    }

    /// Move to the last day of the previous month, keeping the local time of day.
    pub(super) fn last_day_of_previous_month(&mut self) {
        let date = self.local().date().first_of_month();
        self.set_date(add_days(date, -1));
    }

    fn set_date(&mut self, date: Date) {
        let local = self.local();
        let local = date.to_datetime(local.time());
        self.timestamp = resolve(&self.timezone, local, Some(self.is_dst()));
    }
}

/// Pick the instant for a local time.
///
/// `previous_dst` says which side of a change the moment was on before a wall-clock step. A
/// freshly parsed time passes `None`.
pub(super) fn resolve(timezone: &TimeZone, local: DateTime, previous_dst: Option<bool>) -> Timestamp {
    let local_seconds = local
        .to_zoned(TimeZone::UTC)
        .expect("scheduler dates stay in range")
        .timestamp()
        .as_second();
    let current = offset_info(timezone, local_seconds);
    let after = offset_info(timezone, local_seconds - current.offset);
    let mut actual = after;

    // A local time that reads as a UTC time on the other side of a change needs a second look...
    if current.offset == after.offset
        && let Some(previous_dst) = previous_dst
    {
        if current.offset >= 0 && previous_dst && !current.dst {
            let earlier = offset_info(timezone, local_seconds - current.offset - 7_200);
            if earlier.offset != after.offset && i128::from(local_seconds - earlier.offset) < after.transition {
                actual = earlier;
            }
        } else if current.offset <= 0 && current.dst && !previous_dst {
            let later = offset_info(timezone, local_seconds - current.offset + 7_200);
            if later.offset != after.offset && i128::from(local_seconds - later.offset) >= later.transition {
                actual = later;
            }
        }
    }

    let utc = i128::from(local_seconds - actual.offset);
    let in_transition = actual.transition != i128::from(i64::MIN)
        && utc >= actual.transition + i128::from(current.offset - actual.offset)
        && utc < actual.transition;
    let offset = if current.offset != actual.offset && !in_transition {
        actual.offset
    } else {
        current.offset
    };

    Timestamp::new(local_seconds - offset, local.subsec_nanosecond()).expect("scheduler times stay in range")
}

#[derive(Clone, Copy)]
pub(super) struct OffsetInfo {
    pub(super) offset: i64,
    pub(super) transition: i128,
    pub(super) dst: bool,
}

/// The offset in effect at a Unix time, and when the period it belongs to began.
pub(super) fn offset_info(timezone: &TimeZone, seconds: i64) -> OffsetInfo {
    let timestamp = Timestamp::from_second(seconds).expect("scheduler times stay in range");
    let info = timezone.to_offset_info(timestamp);
    let transition = timezone
        .preceding(timestamp + 1.nanosecond())
        .next()
        .map_or(i128::from(i64::MIN), |transition| {
            i128::from(transition.timestamp().as_second())
        });

    OffsetInfo {
        offset: i64::from(info.offset().seconds()),
        transition,
        dst: info.dst().is_dst(),
    }
}

/// The latest offset change at or before a moment.
pub(super) fn last_transition(timezone: &TimeZone, timestamp: Timestamp) -> Option<Timestamp> {
    timezone
        .preceding(timestamp + 1.nanosecond())
        .next()
        .map(|transition| transition.timestamp())
}

fn add_days(date: Date, days: i64) -> Date {
    date.checked_add(days.days()).expect("scheduler dates stay in range")
}

fn time_of_day(seconds: i64, microsecond: i64) -> civil::Time {
    civil::Time::new(
        (seconds / 3_600) as i8,
        (seconds / 60 % 60) as i8,
        (seconds % 60) as i8,
        (microsecond * 1_000) as i32,
    )
    .expect("a normalized time of day is valid")
}
