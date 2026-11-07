use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;

use super::wall_clock::offset_info;

const DAY: i64 = 86_400;

/// Describe how far `then` is from `now`, such as `8 hours from now`, reading both in `timezone`.
///
/// The description counts calendar units of the wall clock: whole years, then months, weeks,
/// days, hours, minutes, and seconds, and names the largest nonzero one. Across a change in the
/// UTC offset, the hour count follows the wall clock with a correction for the change, so a
/// day that daylight saving time shortens can read as `24 hours`, and a correction that leaves a
/// unit negative counts its size.
pub(super) fn from_now(now: Timestamp, then: Timestamp, timezone: &TimeZone) -> String {
    let interval = Interval::between(Moment::new(then, timezone), Moment::new(now, timezone), timezone);
    let units = [
        (interval.years, "year"),
        (interval.months, "month"),
        (interval.days / 7, "week"),
        (interval.days % 7, "day"),
        (interval.hours, "hour"),
        (interval.minutes, "minute"),
        (interval.seconds, "second"),
    ];
    let (count, unit) = units.into_iter().find(|(count, _)| *count > 0).unwrap_or((0, "second"));
    let plural = if count == 1 { "" } else { "s" };
    let direction = if interval.inverted { "from now" } else { "ago" };

    format!("{count} {unit}{plural} {direction}")
}

/// A moment's local fields and offset.
#[derive(Clone, Copy)]
struct Moment {
    fields: [i64; 7],
    seconds: i64,
    offset: i64,
    dst: bool,
}

impl Moment {
    fn new(timestamp: Timestamp, timezone: &TimeZone) -> Self {
        let local = timezone.to_datetime(timestamp);
        let info = timezone.to_offset_info(timestamp);
        Self {
            fields: [
                i64::from(local.year()),
                i64::from(local.month()),
                i64::from(local.day()),
                i64::from(local.hour()),
                i64::from(local.minute()),
                i64::from(local.second()),
                i64::from(local.subsec_nanosecond() / 1_000),
            ],
            seconds: timestamp.as_second(),
            offset: i64::from(info.offset().seconds()),
            dst: info.dst().is_dst(),
        }
    }

    const fn year(&self) -> i64 {
        self.fields[0]
    }

    const fn month(&self) -> i64 {
        self.fields[1]
    }
}

struct Interval {
    years: i64,
    months: i64,
    days: i64,
    hours: i64,
    minutes: i64,
    seconds: i64,
    inverted: bool,
}

impl Interval {
    /// The wall-clock difference from `one` to `two`, inverted when `two` comes first.
    fn between(mut one: Moment, mut two: Moment, timezone: &TimeZone) -> Self {
        let mut inverted = false;
        if one.fields > two.fields {
            std::mem::swap(&mut one, &mut two);
            inverted = true;
        }

        let mut correction = two.offset - one.offset;
        let hour_correction = correction / 3_600;
        let minute_correction = correction % 3_600 / 60;
        let [mut y, mut m, mut d, mut h, mut i, mut s, mut us] =
            std::array::from_fn(|index| two.fields[index] - one.fields[index]);

        // During the repeated hour, local fields can order the moments opposite to their instants...
        if two.seconds < one.seconds {
            let flipped = (i * 60 + s - correction).abs();
            h = flipped / 3_600;
            i = (flipped - h * 3_600) / 60;
            s = flipped % 60;
            inverted = !inverted;
        }

        let base = if inverted { one } else { two };
        range_limit(0, 1_000_000, 1_000_000, &mut us, &mut s);
        range_limit(0, 60, 60, &mut s, &mut i);
        range_limit(0, 60, 60, &mut i, &mut h);
        range_limit(0, 24, 24, &mut h, &mut d);
        range_limit(0, 12, 12, &mut m, &mut y);
        borrow_days(base.year(), base.month(), &mut m, &mut d, inverted);
        range_limit(0, 12, 12, &mut m, &mut y);

        if one.dst && !two.dst {
            if two.seconds - one.seconds + correction < DAY {
                h -= hour_correction;
                i -= minute_correction;
            }
        } else if !one.dst && two.dst {
            let transition = offset_info(timezone, two.seconds).transition;
            let (one_seconds, two_seconds) = (i128::from(one.seconds), i128::from(two.seconds));
            let next_day = one_seconds + i128::from(DAY);
            let within_day_of_change = next_day > transition && next_day <= transition + i128::from(correction);
            if !within_day_of_change
                && two_seconds >= transition
                && i128::from((two.seconds - one.seconds + correction) % DAY) > two_seconds - transition
            {
                h -= hour_correction;
                i -= minute_correction;
            }
        } else if two.seconds - one.seconds >= DAY {
            let change = offset_info(timezone, two.seconds - two.offset);
            correction = one.offset - change.offset;
            let two_seconds = i128::from(two.seconds);
            if two_seconds >= change.transition - i128::from(correction) && two_seconds < change.transition {
                d -= 1;
                h = 24;
            }
        }

        // A correction can leave a unit negative, and the description counts its size...
        Self {
            years: y.abs(),
            months: m.abs(),
            days: d.abs(),
            hours: h.abs(),
            minutes: i.abs(),
            seconds: s.abs(),
            inverted,
        }
    }
}

/// Carry a field that left `start..end` into the next larger field.
const fn range_limit(start: i64, end: i64, adjustment: i64, value: &mut i64, larger: &mut i64) {
    if *value < start {
        let plus_one = *value + 1;
        *larger -= (start - plus_one) / adjustment + 1;
        *value += adjustment * ((start - plus_one) / adjustment) + adjustment;
    }
    if *value >= end {
        *larger += *value / adjustment;
        *value -= adjustment * (*value / adjustment);
    }
}

/// Borrow whole months' days until the day count is no longer negative.
fn borrow_days(mut year: i64, mut month: i64, months: &mut i64, days: &mut i64, inverted: bool) {
    while *days < 0 {
        if !inverted {
            (year, month) = if month == 1 { (year - 1, 12) } else { (year, month - 1) };
        }
        *days += days_in_month(year, month);
        *months -= 1;
        if inverted {
            (year, month) = if month == 12 { (year + 1, 1) } else { (year, month + 1) };
        }
    }
}

fn days_in_month(year: i64, month: i64) -> i64 {
    let date = Date::new(year as i16, month as i8, 1).expect("a valid month");
    i64::from(date.days_in_month())
}
