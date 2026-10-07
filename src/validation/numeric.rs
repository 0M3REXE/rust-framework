use std::cmp::Ordering;
use std::fmt;

use serde_json::Value;

use super::messages::Message;
use super::{Field, Rule};

/// A numeric validation bound, constructed from Rust integer or float values.
///
/// Integer precision is preserved. Floating-point bounds use their decimal
/// display representation. Nonfinite bounds fail validation without panicking.
///
/// ```
/// use laravel::validation::{Number, Rule, Rules};
/// let limit: Number = u64::MAX.into();
/// let rules = Rules::new().field("count", [Rule::MaxValue(limit)]);
/// ```
#[derive(Clone, Debug)]
pub struct Number {
    text: String,
    decimal: Option<Decimal>,
}

impl fmt::Display for Number {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.text)
    }
}

macro_rules! from_number {
    ($($kind:ty),* $(,)?) => {
        $(impl From<$kind> for Number {
            fn from(value: $kind) -> Self {
                let text = value.to_string();
                let decimal = Decimal::parse(&text);
                Self { text, decimal }
            }
        })*
    };
}

from_number!(i8, i16, i32, i64, i128, isize, u8, u16, u32, u64, u128, usize, f32, f64);

#[derive(Clone, Debug)]
struct Decimal {
    negative: bool,
    digits: String,
    magnitude: i128,
}

impl Decimal {
    fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        if !text.parse::<f64>().ok()?.is_finite() {
            return None;
        }
        let negative = text.starts_with('-');
        let text = text.strip_prefix(['+', '-']).unwrap_or(text);
        let (mantissa, exponent) = match text.split_once(['e', 'E']) {
            Some((mantissa, exponent)) => (mantissa, exponent.parse::<i64>().ok()?),
            None => (text, 0),
        };
        let fractional = mantissa.split_once('.').map_or(0, |(_, fraction)| fraction.len());
        let digits = mantissa.replace('.', "");
        let digits = digits.trim_start_matches('0');
        let magnitude = i128::from(exponent) - fractional as i128 + digits.len() as i128;
        Some(Self {
            negative: negative && !digits.is_empty(),
            digits: digits.trim_end_matches('0').to_owned(),
            magnitude,
        })
    }

    fn compare(&self, other: &Self) -> Ordering {
        if self.negative != other.negative {
            return if self.negative {
                Ordering::Less
            } else {
                Ordering::Greater
            };
        }
        let absolute = match (self.digits.is_empty(), other.digits.is_empty()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            (false, false) => self.magnitude.cmp(&other.magnitude).then_with(|| {
                // Compare aligned significant digits without allocating exponent-sized padding.
                (0..self.digits.len().max(other.digits.len()))
                    .map(|index| {
                        self.digits
                            .as_bytes()
                            .get(index)
                            .unwrap_or(&b'0')
                            .cmp(other.digits.as_bytes().get(index).unwrap_or(&b'0'))
                    })
                    .find(|order| *order != Ordering::Equal)
                    .unwrap_or(Ordering::Equal)
            }),
        };
        if self.negative { absolute.reverse() } else { absolute }
    }
}

impl Rule {
    pub(super) fn numeric_failure(&self, field: &Field<'_>) -> Option<Message> {
        let value = match field.value {
            Some(Value::String(text)) => Decimal::parse(text),
            Some(Value::Number(number)) => Decimal::parse(&number.to_string()),
            _ => None,
        };
        let Some(value) = value else {
            return Some(Message::new("numeric"));
        };
        let at_least = |bound: &Number| {
            bound
                .decimal
                .as_ref()
                .is_some_and(|bound| value.compare(bound) != Ordering::Less)
        };
        let at_most = |bound: &Number| {
            bound
                .decimal
                .as_ref()
                .is_some_and(|bound| value.compare(bound) != Ordering::Greater)
        };
        match self {
            Self::MinValue(min) => (!at_least(min)).then(|| Message::new("min_value").with("min", min.to_string())),
            Self::MaxValue(max) => (!at_most(max)).then(|| Message::new("max_value").with("max", max.to_string())),
            Self::Between { min, max } => (!(at_least(min) && at_most(max))).then(|| {
                Message::new("between")
                    .with("min", min.to_string())
                    .with("max", max.to_string())
            }),
            _ => None,
        }
    }
}
