use std::collections::BTreeSet;

/// Rewrite a cron expression's fields for a clock that reads `offset_minutes` ahead of the
/// task's own.
///
/// Returns one expression per group of runs that land on the same shifted days, or `None` when
/// the fields can't be shifted, such as names, `L`, `W`, `#`, a shifted February 29th, or
/// restricted day-of-month and day-of-week fields that must move a day together.
pub(super) fn shift(fields: &[String; 5], offset_minutes: i64) -> Option<Vec<String>> {
    let (hour_offset, minute_offset) = (offset_minutes / 60, offset_minutes % 60);
    let days_are_wildcard = fields[2] == "*" && fields[3] == "*" && fields[4] == "*";
    let every_hour = expand(&fields[1], 0, 23).is_some_and(|hours| hours == (0..=23).collect::<Vec<_>>());

    let mut expressions = Vec::new();
    for (minute_carry, minutes) in shifted_groups(&fields[0], minute_offset, 0, 59, days_are_wildcard && every_hour)? {
        for (hour_carry, hours) in shifted_groups(&fields[1], hour_offset + minute_carry, 0, 23, days_are_wildcard)? {
            let mut parts = fields.clone();
            parts[0].clone_from(&minutes);
            parts[1] = hours;
            expressions.extend(carry_days(fields, parts, hour_carry)?);
        }
    }

    Some(expressions)
}

/// Move the day fields by the day an hour shift carried into.
fn carry_days(fields: &[String; 5], mut parts: [String; 5], carry: i64) -> Option<Vec<String>> {
    if carry == 0 {
        return Some(vec![parts.join(" ")]);
    }

    if fields[4] != "*" {
        if fields[2] != "*" || fields[3] != "*" {
            return None;
        }
        let days = expand(&fields[4], 0, 7)?;
        let shifted: BTreeSet<i64> = days.iter().map(|day| (day + carry).rem_euclid(7)).collect();
        parts[4] = collapse(&shifted.into_iter().collect::<Vec<_>>(), 0, 6);
        return Some(vec![parts.join(" ")]);
    }

    if fields[2] == "*" && fields[3] == "*" {
        return Some(vec![parts.join(" ")]);
    }

    let groups = shift_days_of_month(&fields[2], &fields[3], carry)?;
    Some(
        groups
            .into_iter()
            .map(|(days, months)| {
                parts[2] = days;
                parts[3] = months;
                parts.join(" ")
            })
            .collect(),
    )
}

/// Shift each day of each month by the carry, then group months that land on the same days.
fn shift_days_of_month(day_field: &str, month_field: &str, carry: i64) -> Option<Vec<(String, String)>> {
    let months = expand(month_field, 1, 12)?;
    let days = expand(day_field, 1, 31)?;

    // Keep months in the order the shift first reaches them, as the groups follow that order...
    let mut shifted: Vec<(i64, BTreeSet<i64>)> = Vec::new();
    for month in &months {
        for day in &days {
            if *month == 2 && *day == 29 {
                return None;
            }
            if *day > days_in_month(*month) {
                continue;
            }

            let (mut target_month, mut target_day) = (*month, day + carry);
            while target_day < 1 {
                target_month = if target_month == 1 { 12 } else { target_month - 1 };
                if target_month == 2 {
                    return None;
                }
                target_day += days_in_month(target_month);
            }
            while target_day > days_in_month(target_month) {
                if target_month == 2 {
                    return None;
                }
                target_day -= days_in_month(target_month);
                target_month = if target_month == 12 { 1 } else { target_month + 1 };
            }

            match shifted.iter_mut().find(|(month, _)| *month == target_month) {
                Some((_, days)) => {
                    days.insert(target_day);
                }
                None => shifted.push((target_month, BTreeSet::from([target_day]))),
            }
        }
    }
    if shifted.is_empty() {
        return None;
    }

    let mut groups: Vec<(Vec<i64>, Vec<i64>)> = Vec::new();
    for (month, days) in shifted {
        let days: Vec<i64> = days.into_iter().collect();
        match groups.iter_mut().find(|(group, _)| *group == days) {
            Some((_, months)) => months.push(month),
            None => groups.push((days, vec![month])),
        }
    }

    Some(
        groups
            .into_iter()
            .map(|(days, mut months)| {
                months.sort_unstable();
                (collapse(&days, 1, 31), collapse(&months, 1, 12))
            })
            .collect(),
    )
}

/// The days in a month of a common year.
const fn days_in_month(month: i64) -> i64 {
    match month {
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Shift a field's values and group them by the carry into the next larger field, in the order
/// the carries first appear. Merging puts every value in one group without a carry.
fn shifted_groups(field: &str, offset: i64, min: i64, max: i64, merge: bool) -> Option<Vec<(i64, String)>> {
    if offset == 0 {
        return Some(vec![(0, field.to_owned())]);
    }

    let modulus = max - min + 1;
    let mut groups: Vec<(i64, Vec<i64>)> = Vec::new();
    for value in expand(field, min, max)? {
        let carry = (value + offset - min).div_euclid(modulus);
        let shifted = value + offset - carry * modulus;
        match groups.iter_mut().find(|(group, _)| *group == carry) {
            Some((_, values)) => values.push(shifted),
            None => groups.push((carry, vec![shifted])),
        }
    }
    if merge && groups.len() > 1 {
        let merged = groups.drain(..).flat_map(|(_, values)| values).collect();
        groups.push((0, merged));
    }

    Some(
        groups
            .into_iter()
            .map(|(carry, mut values)| {
                values.sort_unstable();
                (carry, collapse(&values, min, max))
            })
            .collect(),
    )
}

/// The sorted values a numeric field matches, or `None` for syntax the shift doesn't handle.
fn expand(field: &str, min: i64, max: i64) -> Option<Vec<i64>> {
    let mut values = BTreeSet::new();
    for part in field.split(',') {
        let (range, step) = match part.split_once('/') {
            Some((range, step)) => (range, Some(digits(step)?)),
            None => (part, None),
        };
        if step == Some(0) {
            return None;
        }
        let (start, end) = if range == "*" {
            (min, max)
        } else if let Some((start, end)) = range.split_once('-') {
            (digits(start)?, digits(end)?)
        } else {
            let start = digits(range)?;
            (start, if step.is_none() { start } else { max })
        };
        if start < min || end > max || start > end {
            return None;
        }
        values.extend((start..=end).step_by(step.unwrap_or(1) as usize));
    }

    Some(values.into_iter().collect())
}

fn digits(text: &str) -> Option<i64> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// Write sorted values in the shortest field syntax: `*`, a range, a step, or a list.
fn collapse(values: &[i64], min: i64, max: i64) -> String {
    if values.iter().copied().eq(min..=max) {
        return "*".to_owned();
    }
    if let [value] = values {
        return value.to_string();
    }

    let steps: BTreeSet<i64> = values.windows(2).map(|pair| pair[1] - pair[0]).collect();
    if values.len() < 3 || steps.len() > 1 {
        return collapse_runs(values);
    }

    let (first, last, step) = (values[0], values[values.len() - 1], values[1] - values[0]);
    if step == 1 {
        format!("{first}-{last}")
    } else if first == min && last + step > max {
        format!("*/{step}")
    } else {
        format!("{first}-{last}/{step}")
    }
}

/// Write runs of three or more consecutive values as ranges.
fn collapse_runs(values: &[i64]) -> String {
    let mut runs: Vec<Vec<i64>> = Vec::new();
    for value in values {
        match runs.last_mut() {
            Some(run) if run.last() == Some(&(value - 1)) => run.push(*value),
            _ => runs.push(vec![*value]),
        }
    }

    runs.iter()
        .map(|run| {
            if run.len() >= 3 {
                format!("{}-{}", run[0], run[run.len() - 1])
            } else {
                run.iter().map(i64::to_string).collect::<Vec<_>>().join(",")
            }
        })
        .collect::<Vec<_>>()
        .join(",")
}
