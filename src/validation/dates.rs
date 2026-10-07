use std::cmp::Ordering;

use jiff::Timestamp;
use jiff::civil::Date;
use serde_json::Value;

use super::messages::Message;
use super::{Field, Rule};

fn calendar(value: Option<&Value>) -> Option<Date> {
    let text = value?.as_str()?;
    let bytes = text.as_bytes();
    if bytes.len() != 10
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || &bytes[..4] == b"0000"
        || !bytes
            .iter()
            .enumerate()
            .all(|(index, byte)| matches!(index, 4 | 7) || byte.is_ascii_digit())
    {
        return None;
    }
    text.parse().ok()
}

fn datetime(value: Option<&Value>) -> Option<Timestamp> {
    let text = value?.as_str()?;
    let bytes = text.as_bytes();
    if bytes.len() < 20
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || !matches!(bytes[10], b'T' | b't')
        || bytes[13] != b':'
        || bytes[16] != b':'
        || !bytes[..19]
            .iter()
            .enumerate()
            .all(|(index, byte)| matches!(index, 4 | 7 | 10 | 13 | 16) || byte.is_ascii_digit())
        || &bytes[11..13] >= b"24".as_slice()
        || &bytes[14..16] >= b"60".as_slice()
        || &bytes[17..19] >= b"60".as_slice()
    {
        return None;
    }
    let mut end = 19;
    if bytes.get(end) == Some(&b'.') {
        end += 1;
        let start = end;
        while bytes.get(end).is_some_and(u8::is_ascii_digit) {
            end += 1;
        }
        // Keep the submitted precision representable by Timestamp.
        if !(1..=9).contains(&(end - start)) {
            return None;
        }
    }
    let offset = &bytes[end..];
    match offset {
        [b'Z' | b'z'] => {}
        [b'+' | b'-', h1, h2, b':', m1, m2]
            if [h1, h2, m1, m2].iter().all(|byte| byte.is_ascii_digit())
                && &offset[1..3] < b"24".as_slice()
                && &offset[4..6] < b"60".as_slice() => {}
        _ => return None,
    }
    text.parse().ok()
}

enum Temporal {
    Calendar(Date),
    Instant(Timestamp),
}

impl Temporal {
    fn parse(value: Option<&Value>) -> Option<Self> {
        calendar(value)
            .map(Self::Calendar)
            .or_else(|| datetime(value).map(Self::Instant))
    }

    fn compare(self, other: Self) -> Option<Ordering> {
        match (self, other) {
            (Self::Calendar(left), Self::Calendar(right)) => Some(left.cmp(&right)),
            (Self::Instant(left), Self::Instant(right)) => Some(left.cmp(&right)),
            _ => None,
        }
    }
}

impl Rule {
    pub(super) fn date_failure(&self, field: &Field<'_>) -> Option<Message> {
        let other = match self {
            Self::Date => return calendar(field.value).is_none().then(|| Message::new("date")),
            Self::DateTime => return datetime(field.value).is_none().then(|| Message::new("datetime")),
            Self::After(other) | Self::AfterOrEqual(other) | Self::Before(other) | Self::BeforeOrEqual(other) => other,
            _ => return None,
        };
        let Some(value) = Temporal::parse(field.value) else {
            return Some(Message::new("date"));
        };
        let order = Temporal::parse(field.get(other)).and_then(|other| value.compare(other));
        let (rule, valid) = match self {
            Self::After(_) => ("after", order.is_some_and(Ordering::is_gt)),
            Self::AfterOrEqual(_) => ("after_or_equal", order.is_some_and(Ordering::is_ge)),
            Self::Before(_) => ("before", order.is_some_and(Ordering::is_lt)),
            Self::BeforeOrEqual(_) => ("before_or_equal", order.is_some_and(Ordering::is_le)),
            _ => unreachable!(),
        };
        (!valid).then(|| {
            let label = field.other_label(other);
            Message::new(rule).with("date", label.clone()).with("other", label)
        })
    }
}
