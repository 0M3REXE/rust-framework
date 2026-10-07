use jiff::civil::Date;
use serde_json::Value;

use super::messages::Message;
use super::{Field, Rule};

fn parse(value: Option<&Value>) -> Option<Date> {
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

impl Rule {
    pub(super) fn date_failure(&self, field: &Field<'_>) -> Option<Message> {
        let Some(value) = parse(field.value) else {
            return Some(Message::new("date"));
        };
        let other = match self {
            Self::After(other) | Self::AfterOrEqual(other) | Self::Before(other) | Self::BeforeOrEqual(other) => other,
            _ => return None,
        };
        let reference = parse(field.get(other));
        let (rule, valid) = match self {
            Self::After(_) => ("after", reference.is_some_and(|other| value > other)),
            Self::AfterOrEqual(_) => ("after_or_equal", reference.is_some_and(|other| value >= other)),
            Self::Before(_) => ("before", reference.is_some_and(|other| value < other)),
            Self::BeforeOrEqual(_) => ("before_or_equal", reference.is_some_and(|other| value <= other)),
            _ => unreachable!(),
        };
        (!valid).then(|| {
            let label = field.other_label(other);
            Message::new(rule).with("date", label.clone()).with("other", label)
        })
    }
}
