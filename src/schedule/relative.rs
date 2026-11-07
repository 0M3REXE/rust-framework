use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Timestamp, Unit};

/// Describe how far `then` is from `now`, such as `8 hours from now`, naming the largest nonzero
/// unit.
///
/// Years and months count calendar months in `timezone`. Smaller units count the real time
/// between the two instants, so a day that daylight saving time lengthens still reads as `1 day`.
pub(super) fn from_now(now: Timestamp, then: Timestamp, timezone: &TimeZone) -> String {
    let months = calendar_months(now, then, timezone);
    let seconds = now
        .until((Unit::Second, then))
        .expect("scheduler times stay in range")
        .get_seconds();
    let units = [
        (months / 12, "year"),
        (months % 12, "month"),
        (seconds / 604_800, "week"),
        (seconds / 86_400, "day"),
        (seconds / 3_600, "hour"),
        (seconds / 60, "minute"),
        (seconds, "second"),
    ];
    let (count, unit) = units.into_iter().find(|(count, _)| *count > 0).unwrap_or((0, "second"));
    let plural = if count == 1 { "" } else { "s" };

    format!("{count} {unit}{plural} from now")
}

/// Whole calendar months from `now` to `then` on the local clock, borrowing days from the months
/// after `now` when the later day of the month is earlier.
fn calendar_months(now: Timestamp, then: Timestamp, timezone: &TimeZone) -> i64 {
    let (one, two) = (timezone.to_datetime(now), timezone.to_datetime(then));
    let fields = |time: jiff::civil::DateTime| {
        [
            i64::from(time.year()),
            i64::from(time.month()),
            i64::from(time.day()),
            i64::from(time.hour()),
            i64::from(time.minute()),
            i64::from(time.second()),
            i64::from(time.subsec_nanosecond() / 1_000),
        ]
    };
    let (one_fields, two_fields) = (fields(one), fields(two));
    let [mut y, mut m, mut d, mut h, mut i, mut s, mut us] =
        std::array::from_fn(|index| two_fields[index] - one_fields[index]);

    carry(1_000_000, &mut us, &mut s);
    carry(60, &mut s, &mut i);
    carry(60, &mut i, &mut h);
    carry(24, &mut h, &mut d);
    carry(12, &mut m, &mut y);
    let (mut year, mut month) = (one_fields[0], one_fields[1]);
    while d < 0 {
        d += i64::from(
            Date::new(year as i16, month as i8, 1)
                .expect("a valid month")
                .days_in_month(),
        );
        m -= 1;
        (year, month) = if month == 12 { (year + 1, 1) } else { (year, month + 1) };
    }
    carry(12, &mut m, &mut y);

    y * 12 + m
}

/// Move whole multiples of `size` from a field that left `0..size` into the next larger field.
const fn carry(size: i64, value: &mut i64, larger: &mut i64) {
    *larger += value.div_euclid(size);
    *value = value.rem_euclid(size);
}
