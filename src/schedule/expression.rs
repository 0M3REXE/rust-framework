use std::cmp::Ordering;
use std::fmt;

use jiff::Timestamp;
use jiff::civil::{Date, Weekday};
use jiff::tz::TimeZone;

use super::wall_clock::{self, WallClock};

const MINUTE: usize = 0;
const HOUR: usize = 1;
const DAY: usize = 2;
const MONTH: usize = 3;
const WEEKDAY: usize = 4;

/// The order the search checks fields in, widest first.
const ORDER: [usize; 5] = [MONTH, DAY, WEEKDAY, HOUR, MINUTE];

/// How many field steps a search takes before it calls the expression impossible.
const MAX_STEPS: usize = 1_000;

/// A validated five-field cron expression, and the search that finds its runs.
///
/// The search starts at a minute in the task's timezone and steps one field at a time until every
/// field matches. Steps follow the wall clock, so a time that daylight saving time skips moves
/// to the first time after the gap, and the hour after a change also matches the hour before it.
#[derive(Clone, Debug)]
pub(super) struct Expression {
    fields: [String; 5],
}

/// Why a search found no run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SearchError {
    Impossible,
    NoNearestWeekday,
    StepOutOfRange,
}

impl SearchError {
    /// A combined day-of-month and day-of-week search drops a side that fails this way.
    const fn drops_side(self) -> bool {
        matches!(self, Self::Impossible | Self::NoNearestWeekday)
    }
}

impl fmt::Display for SearchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Impossible => "the cron expression has no run within 1000 search steps",
            Self::NoNearestWeekday => "the cron expression's `W` day has no nearby weekday",
            Self::StepOutOfRange => "the cron expression's stepped range is out of bounds",
        })
    }
}

impl Expression {
    pub(super) fn parse(fields: &[String; 5]) -> Result<Self, String> {
        if [MINUTE, HOUR, MONTH].iter().any(|position| fields[*position] == "?")
            || (fields[DAY] == "?" && fields[WEEKDAY] == "?")
        {
            return Err("`?` may only replace one of the day fields".to_owned());
        }
        for (position, value) in fields.iter().enumerate() {
            if !Field::at(position).validate(value) {
                return Err(format!("invalid cron field value `{value}` at position {position}"));
            }
        }

        Ok(Self { fields: fields.clone() })
    }

    /// The first run after the minute containing `from`.
    pub(super) fn next_run(&self, from: Timestamp, timezone: &TimeZone) -> Result<WallClock, SearchError> {
        self.search(from, timezone, false, false)
    }

    /// The last run at or before the minute containing `from`.
    pub(super) fn previous_run(&self, from: Timestamp, timezone: &TimeZone) -> Result<WallClock, SearchError> {
        self.search(from, timezone, true, true)
    }

    /// Whether the minute containing `at` is a run, so a listed run time is always due.
    pub(super) fn is_due(&self, at: Timestamp, timezone: &TimeZone) -> bool {
        let minute = start_of_minute(at);
        self.search(minute, timezone, false, true)
            .is_ok_and(|run| run.timestamp() == minute)
    }

    fn search(
        &self,
        from: Timestamp,
        timezone: &TimeZone,
        backward: bool,
        include_current: bool,
    ) -> Result<WallClock, SearchError> {
        if !matches!(self.fields[DAY].as_str(), "*") && !matches!(self.fields[WEEKDAY].as_str(), "*") {
            return self.search_either_day(from, timezone, backward, include_current);
        }

        let current = start_of_minute(from);
        let mut run = WallClock::new(current, timezone.clone());
        let parts: Vec<(usize, &str)> = ORDER
            .iter()
            .map(|position| (*position, self.fields[*position].as_str()))
            .filter(|(_, part)| *part != "*")
            .collect();

        'steps: for _ in 0..MAX_STEPS {
            for (position, part) in &parts {
                let field = Field::at(*position);
                let mut satisfied = false;
                for item in part.split(',') {
                    if field.is_satisfied_by(&run, item.trim(), backward)? {
                        satisfied = true;
                        break;
                    }
                }
                if !satisfied {
                    field.increment(&mut run, backward, Some(part))?;
                    continue 'steps;
                }
            }

            if !include_current && run.timestamp() == current {
                let minute = (self.fields[MINUTE] != "*").then_some(self.fields[MINUTE].as_str());
                Field::Minute.increment(&mut run, backward, minute)?;
                continue;
            }

            return Ok(run);
        }

        Err(SearchError::Impossible)
    }

    /// Search each restricted day field on its own, and take the nearer run by its local time.
    fn search_either_day(
        &self,
        from: Timestamp,
        timezone: &TimeZone,
        backward: bool,
        include_current: bool,
    ) -> Result<WallClock, SearchError> {
        let side = |day: &str, weekday: &str| {
            let mut fields = self.fields.clone();
            day.clone_into(&mut fields[DAY]);
            weekday.clone_into(&mut fields[WEEKDAY]);
            match (Self { fields }).search(from, timezone, backward, include_current) {
                Ok(run) => Ok(Some(run)),
                Err(error) if error.drops_side() => Ok(None),
                Err(error) => Err(error),
            }
        };
        let day = side(&self.fields[DAY], "*")?;
        let weekday = side("*", &self.fields[WEEKDAY])?;

        let mut runs: Vec<WallClock> = [
            day.filter(|_| self.fields[DAY] != "?"),
            weekday.filter(|_| self.fields[WEEKDAY] != "?"),
        ]
        .into_iter()
        .flatten()
        .collect();
        runs.sort_by_key(WallClock::local);
        if backward {
            runs.reverse();
        }

        runs.into_iter().next().ok_or(SearchError::Impossible)
    }
}

fn start_of_minute(timestamp: Timestamp) -> Timestamp {
    Timestamp::from_second(timestamp.as_second().div_euclid(60) * 60).expect("a minute start is in range")
}

#[derive(Clone, Copy)]
enum Field {
    Minute,
    Hour,
    DayOfMonth,
    Month,
    DayOfWeek,
}

impl Field {
    const fn at(position: usize) -> Self {
        match position {
            MINUTE => Self::Minute,
            HOUR => Self::Hour,
            DAY => Self::DayOfMonth,
            MONTH => Self::Month,
            _ => Self::DayOfWeek,
        }
    }

    const fn range(self) -> (i64, i64) {
        match self {
            Self::Minute => (0, 59),
            Self::Hour => (0, 23),
            Self::DayOfMonth => (1, 31),
            Self::Month => (1, 12),
            Self::DayOfWeek => (0, 7),
        }
    }

    fn convert_literals(self, value: &str) -> String {
        let literals: &[&str] = match self {
            Self::Month => &[
                "JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC",
            ],
            Self::DayOfWeek => &["MON", "TUE", "WED", "THU", "FRI", "SAT", "SUN"],
            _ => &[],
        };
        let upper = value.to_ascii_uppercase();
        literals
            .iter()
            .position(|literal| *literal == upper)
            .map_or_else(|| value.to_owned(), |index| (index + 1).to_string())
    }

    fn validate(self, value: &str) -> bool {
        if self.validate_common(value) {
            return match self {
                Self::DayOfMonth => !(value.contains(',') && (value.contains('W') || value.contains('L'))),
                _ => true,
            };
        }

        match self {
            Self::DayOfMonth => {
                !value.contains(',')
                    && (value == "?" || value == "L" || value.strip_suffix('W').is_some_and(|day| self.validate(day)))
            }
            Self::DayOfWeek => {
                if value == "?" {
                    return true;
                }
                if value.contains('#') {
                    let mut chunks = value.split('#');
                    let weekday = self.convert_literals(chunks.next().unwrap_or_default());
                    let nth = chunks.next().unwrap_or_default();
                    if self.validate_common(&weekday) && is_numeric(nth) && (1..=5).contains(&php_int(nth)) {
                        return true;
                    }
                }
                value.strip_suffix('L').is_some_and(|weekday| self.validate(weekday))
            }
            _ => false,
        }
    }

    fn validate_common(self, value: &str) -> bool {
        let value = self.convert_literals(value);
        if value == "*" {
            return true;
        }
        if value.contains(',') {
            return value.split(',').all(|item| self.validate(item));
        }
        if value.contains('/') {
            let mut chunks = value.split('/');
            let range = chunks.next().unwrap_or_default();
            let step = chunks.next().unwrap_or_default();
            return !is_numeric(range) && self.validate(range) && is_positive_integer(step);
        }
        if value.contains('-') {
            let mut chunks = value.split('-');
            let (Some(start), Some(end), None) = (chunks.next(), chunks.next(), chunks.next()) else {
                return false;
            };
            let (start, end) = (self.convert_literals(start), self.convert_literals(end));
            return start != "*" && end != "*" && self.validate(&start) && self.validate(&end);
        }
        if !is_numeric(&value) || value.contains('.') {
            return false;
        }
        let (min, max) = self.range();
        (min..=max).contains(&php_int(&value))
    }

    fn is_satisfied_by(self, date: &WallClock, value: &str, backward: bool) -> Result<bool, SearchError> {
        let local = date.local();
        match self {
            Self::Minute => Ok(value == "?" || self.is_satisfied(i64::from(local.minute()), value)?),
            Self::Hour => {
                let hour = i64::from(local.hour());
                if self.is_satisfied(hour, value)? {
                    return Ok(true);
                }

                // In the hour after a change, also match the hour the clock skipped or repeated...
                let timestamp = date.timestamp();
                let changed_recently = wall_clock::last_transition(date.timezone(), timestamp)
                    .is_some_and(|transition| transition.as_second() > timestamp.as_second() - 3_600);
                if changed_recently {
                    let offset =
                        |seconds| wall_clock::offset_info(date.timezone(), timestamp.as_second() + seconds).offset;
                    let change = offset(3_600) - offset(-3_600);
                    if change >= 3_600 {
                        return self.is_satisfied(hour - 1, value);
                    }
                    if !backward && change <= -3_600 {
                        return self.is_satisfied(hour + 1, value);
                    }
                }
                Ok(false)
            }
            Self::DayOfMonth => {
                let date = local.date();
                if value == "?" {
                    return Ok(true);
                }
                if value == "L" {
                    return Ok(date.day() == date.days_in_month());
                }
                if let Some(position) = value.find('W').filter(|position| *position > 0) {
                    let nearest = nearest_weekday(date.year(), date.month(), php_int(&value[..position]))
                        .ok_or(SearchError::NoNearestWeekday)?;
                    return Ok(date.day() == nearest);
                }
                self.is_satisfied(i64::from(date.day()), value)
            }
            Self::Month => {
                if value == "?" {
                    return Ok(true);
                }
                self.is_satisfied(i64::from(local.month()), &self.convert_literals(value))
            }
            Self::DayOfWeek => {
                if value == "?" {
                    return Ok(true);
                }
                self.is_weekday(local.date(), &self.convert_literals(value))
            }
        }
    }

    fn is_weekday(self, date: Date, value: &str) -> Result<bool, SearchError> {
        let sunday_zero = i64::from(date.weekday().to_sunday_zero_offset());
        let monday_one = i64::from(date.weekday().to_monday_one_offset());

        if let Some(position) = value.find('L').filter(|position| *position > 0) {
            let weekday = php_int(&self.convert_literals(&value[..position])) % 7;
            let remaining = i64::from(date.days_in_month() - date.day());
            return Ok(weekday == sunday_zero && remaining < 7);
        }

        if let Some(position) = value.find('#').filter(|position| *position > 0) {
            let weekday = &value[..position];
            let nth = php_int(value[position + 1..].split('#').next().unwrap_or_default());
            let weekday = if weekday == "0" {
                7
            } else {
                php_int(&self.convert_literals(weekday))
            };
            if monday_one != weekday {
                return Ok(false);
            }
            let mut count = 0;
            let mut day = 1;
            while day < date.days_in_month() + 1 {
                let candidate = date.with().day(day).build().expect("a day within the month");
                if i64::from(candidate.weekday().to_monday_one_offset()) == weekday {
                    count += 1;
                    if count >= nth {
                        break;
                    }
                }
                day += 1;
            }
            return Ok(date.day() == day);
        }

        let mut value = value.to_owned();
        if value.contains('-') {
            let mut parts: Vec<&str> = value.split('-').collect();
            if parts[0] == "7" {
                parts[0] = "0";
            } else if parts[1] == "0" {
                parts[1] = "7";
            }
            value = parts.join("-");
        }
        let weekday = if value.contains('7') { monday_one } else { sunday_zero };

        self.is_satisfied(weekday, &value)
    }

    fn is_satisfied(self, date_value: i64, value: &str) -> Result<bool, SearchError> {
        if value.contains('/') {
            return self.is_in_steps(date_value, value);
        }
        if let Some((start, end)) = value.split_once('-') {
            let start = php_int(&self.convert_literals(start.trim()));
            let end = php_int(&self.convert_literals(end.trim()));
            return Ok(date_value >= start && date_value <= end);
        }

        Ok(value == "*" || date_value == php_int(value))
    }

    fn is_in_steps(self, date_value: i64, value: &str) -> Result<bool, SearchError> {
        let (min, max) = self.range();
        let (range, step) = value
            .split_once('/')
            .map(|(range, step)| (range.trim(), step.trim()))
            .unwrap_or((value, "0"));
        let step = php_int(step);
        if step == 0 {
            return Ok(false);
        }
        let range = if range == "*" {
            format!("{min}-{max}")
        } else {
            range.to_owned()
        };
        let (start, end) = match range.split_once('-') {
            Some((start, end)) => (php_int(start), php_int(end)),
            None => (php_int(&range), php_int(&range)),
        };
        if start < min || start > max || start > end || end < min || end > max {
            return Err(SearchError::StepOutOfRange);
        }

        let matches = if step > max {
            date_value == min + step % (max - min + 1)
        } else if step > end - start {
            date_value == start
        } else {
            date_value >= start && date_value <= end && (date_value - start) % step == 0
        };
        Ok(matches)
    }

    fn increment(self, date: &mut WallClock, backward: bool, part: Option<&str>) -> Result<(), SearchError> {
        match self {
            Self::Minute => increment_minutes(date, backward, part),
            Self::Hour => increment_hours(date, backward, part),
            Self::DayOfMonth | Self::DayOfWeek => {
                if backward {
                    date.add_days(-1);
                    date.set_time(23, 59);
                } else {
                    date.add_days(1);
                    date.set_time(0, 0);
                }
                Ok(())
            }
            Self::Month => {
                if backward {
                    date.last_day_of_previous_month();
                    date.set_time(23, 59);
                } else {
                    date.first_day_of_next_month();
                    date.set_time(0, 0);
                }
                Ok(())
            }
        }
    }

    /// Every value a minute or hour field lists, in the order the field lists them.
    fn values(self, expression: &str) -> Vec<i64> {
        let (min, max) = self.range();
        if expression.contains(',') {
            return expression.split(',').flat_map(|item| self.values(item)).collect();
        }
        if !expression.contains('-') && !expression.contains('/') {
            return vec![php_int(expression)];
        }

        let (start, end, step) = match expression.split_once('/') {
            None => {
                let (start, end) = expression.split_once('-').unwrap_or((expression, expression));
                (start.to_owned(), php_int(end.split('-').next().unwrap_or(end)), 1)
            }
            Some((range, step)) => {
                let (start, end) = range
                    .trim()
                    .split_once('-')
                    .map_or((range.trim(), max), |(start, end)| (start, php_int(end)));
                (start.to_owned(), end, php_int(step.trim()))
            }
        };
        let start = if start == "*" { min } else { php_int(&start) };
        let mut values = if step >= max {
            vec![min + step % (max - min + 1)]
        } else {
            (start..=end).step_by(step.max(1) as usize).collect()
        };
        values.sort_unstable();
        values
    }
}

fn increment_minutes(date: &mut WallClock, backward: bool, part: Option<&str>) -> Result<(), SearchError> {
    let Some(part) = part else {
        date.shift(if backward { -60 } else { 60 });
        return Ok(());
    };

    let mut items: Vec<&str> = part.split(',').collect();
    insertion_sort(&mut items, compare_php_strings);
    let minutes: Vec<i64> = items.iter().flat_map(|item| Field::Minute.values(item)).collect();
    let target = target_value(&minutes, date.minute(), backward)?;
    let mut minute = date.minute();

    if backward {
        if minute <= target {
            date.shift(-(minute + 1) * 60);
            minute = date.minute();
        }
        date.shift(-(minute - target) * 60);
    } else {
        if minute >= target {
            date.shift((60 - minute) * 60);
            minute = date.minute();

            // A change shorter than an hour can skip past the target, so stop at the hour's start...
            if minute > target {
                return Ok(());
            }
        }
        date.shift((target - minute) * 60);
    }

    Ok(())
}

fn increment_hours(date: &mut WallClock, backward: bool, part: Option<&str>) -> Result<(), SearchError> {
    let original = date.timestamp();
    let Some(part) = part.filter(|part| *part != "*") else {
        date.shift(if backward { -3_600 } else { 3_600 });
        start_hour(date, backward, original);
        return Ok(());
    };

    let hours: Vec<i64> = part.split(',').flat_map(|item| Field::Hour.values(item)).collect();
    let target = target_value(&hours, date.hour(), backward)?;
    let mut hour = date.hour();
    let original_dst = date.is_dst();
    let original_day = i64::from(date.local().day());
    let previous_offset = date.offset();

    if backward {
        if hour <= target {
            date.shift(-(hour + 1) * 3_600);
            let local = date.local();
            if i64::from(local.day()) != original_day - 1 && local.hour() != 23 {
                date.shift(previous_offset - date.offset());
            }
            hour = date.hour();
        }
        date.shift(-(hour - target) * 3_600);
    } else {
        if hour >= target {
            date.shift((24 - hour) * 3_600);
            let local = date.local();
            if i64::from(local.day()) != original_day + 1 && local.hour() != 0 {
                date.shift(previous_offset - date.offset());
            }
            hour = date.hour();
        }
        date.shift((target - hour) * 3_600);
    }

    if !original_dst && date.is_dst() {
        date.shift(-3_600);
    }
    start_hour(date, backward, original);

    let hour = date.hour();
    if backward && (hour == target - 1 || (hour == 23 && target == 0)) {
        date.shift(3_600);

        // A change shorter than an hour overshoots the target, so pull back to its last minute...
        if date.hour() != target {
            date.set_time(target, 59);
        }
    }

    Ok(())
}

/// Move to the hour's first minute, or its last when searching backward, without moving back
/// past where the step started.
fn start_hour(date: &mut WallClock, backward: bool, original: Timestamp) {
    date.set_time(date.hour(), if backward { 59 } else { 0 });
    if !backward && date.timestamp() <= original {
        date.shift(3_600);
    } else if backward && date.timestamp() >= original {
        date.shift(-3_600);
    }
}

/// The listed value after `current`, or before it when searching backward, wrapping around.
fn target_value(values: &[i64], current: i64, backward: bool) -> Result<i64, SearchError> {
    let mut position = if backward { values.len().saturating_sub(1) } else { 0 };
    for (index, pair) in values.windows(2).enumerate() {
        if !backward && current >= pair[0] && current < pair[1] {
            position = index + 1;
            break;
        }
        if backward && current > pair[0] && current <= pair[1] {
            position = index;
            break;
        }
    }

    values.get(position).copied().ok_or(SearchError::Impossible)
}

/// The weekday nearest a day of the month, as a day of the month.
fn nearest_weekday(year: i16, month: i8, day: i64) -> Option<i8> {
    let overflowing = |day: i64| {
        Date::new(year, month, 1)
            .ok()?
            .checked_add(jiff::Span::new().days(day - 1))
            .ok()
    };
    let is_weekday = |date: Date| !matches!(date.weekday(), Weekday::Saturday | Weekday::Sunday);

    let target = overflowing(day)?;
    if is_weekday(target) {
        return Some(target.day());
    }
    let last = i64::from(target.days_in_month());
    for adjustment in [-1, 1, -2, 2] {
        let adjusted = day + adjustment;
        if adjusted > 0 && adjusted <= last {
            let candidate = overflowing(adjusted)?;
            if is_weekday(candidate) && candidate.month() == month {
                return Some(candidate.day());
            }
        }
    }

    None
}

/// Whether text reads as a number, allowing surrounding whitespace, a sign, a fraction, and an
/// exponent.
fn is_numeric(value: &str) -> bool {
    let value = value.trim_start_matches([' ', '\t', '\n', '\r', '\x0b', '\x0c']);
    let value = value.trim_end_matches([' ', '\t', '\n', '\r', '\x0b', '\x0c']);
    let value = value.strip_prefix(['+', '-']).unwrap_or(value);
    let (mantissa, exponent) = match value.find(['e', 'E']) {
        Some(position) => (&value[..position], Some(&value[position + 1..])),
        None => (value, None),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = |text: &str| text.bytes().all(|byte| byte.is_ascii_digit());
    let mantissa_valid = digits(whole) && digits(fraction) && !(whole.is_empty() && fraction.is_empty());
    let exponent_valid = exponent.is_none_or(|exponent| {
        let exponent = exponent.strip_prefix(['+', '-']).unwrap_or(exponent);
        !exponent.is_empty() && digits(exponent)
    });

    mantissa_valid && exponent_valid
}

fn is_positive_integer(value: &str) -> bool {
    let digits = value.strip_prefix('+').unwrap_or(value);
    !digits.is_empty() && !digits.starts_with('0') && digits.bytes().all(|byte| byte.is_ascii_digit())
}

/// Read text as an integer the way a loose numeric cast does: a numeric string becomes its
/// truncated value, and anything else becomes its leading digits, or zero.
fn php_int(value: &str) -> i64 {
    if is_numeric(value) {
        return value.trim().parse::<f64>().map_or(0, |number| number as i64);
    }
    let value = value.trim_start();
    let (sign, digits) = match value.strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, value.strip_prefix('+').unwrap_or(value)),
    };
    let end = digits.find(|c: char| !c.is_ascii_digit()).unwrap_or(digits.len());
    sign * digits[..end].parse::<i64>().unwrap_or(0)
}

/// Compare two strings numerically when both are numbers, and bytewise otherwise.
fn compare_php_strings(left: &&str, right: &&str) -> Ordering {
    if is_numeric(left) && is_numeric(right) {
        let (left, right) = (
            left.trim().parse::<f64>().unwrap_or(0.0),
            right.trim().parse::<f64>().unwrap_or(0.0),
        );
        return left.partial_cmp(&right).unwrap_or(Ordering::Equal);
    }
    left.cmp(right)
}

fn insertion_sort<T>(items: &mut [T], compare: impl Fn(&T, &T) -> Ordering) {
    for index in 1..items.len() {
        let mut position = index;
        while position > 0 && compare(&items[position - 1], &items[position]) == Ordering::Greater {
            items.swap(position - 1, position);
            position -= 1;
        }
    }
}
