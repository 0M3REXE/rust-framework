use std::collections::HashSet;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use futures_util::future::BoxFuture;

use serde_json::Value;

use super::{Field, RuleError, ValidationRule, filled};

/// A built-in or custom input validation rule.
#[derive(Clone)]
pub enum Rule {
    /// Stop this field and its children after its first validation failure.
    /// Its position in the rule list does not affect when it takes effect.
    Bail,
    /// Require a present, non-null, nonempty value. Zero and false are valid.
    Required,
    /// Require a string without coercing other values.
    String,
    /// Limit a string's Unicode scalar count, inclusively.
    MaxLength(usize),
    /// Require at least this many entries in an array or object.
    MinItems(usize),
    /// Allow at most this many entries in an array or object.
    MaxItems(usize),
    /// Require strictly distinct submitted values in a collection.
    /// Comparison is case-sensitive and does not coerce strings or numbers.
    Distinct,
    /// Require a filled value when another field matches the configured value.
    RequiredIf {
        /// Another input path, relative to the current object.
        field: String,
        /// The value that activates this rule.
        value: Value,
    },
    /// Require a filled value when any of the other fields is filled.
    RequiredWith(Vec<String>),
    /// Reject a filled value when another field matches the configured value.
    ProhibitedIf {
        /// Another input path, relative to the current object.
        field: String,
        /// The value that activates this rule.
        value: Value,
    },
    /// Require the same submitted value in `<name>_confirmation`.
    Confirmed,
    /// A rule supplied by an application or package. Use [`Rule::custom`].
    Custom(CustomRule),
}

impl std::fmt::Debug for Rule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Bail => f.write_str("Bail"),
            Self::Required => f.write_str("Required"),
            Self::String => f.write_str("String"),
            Self::MaxLength(max) => f.debug_tuple("MaxLength").field(max).finish(),
            Self::MinItems(min) => f.debug_tuple("MinItems").field(min).finish(),
            Self::MaxItems(max) => f.debug_tuple("MaxItems").field(max).finish(),
            Self::Distinct => f.write_str("Distinct"),
            Self::RequiredIf { field, value } => f
                .debug_struct("RequiredIf")
                .field("field", field)
                .field("value", value)
                .finish(),
            Self::RequiredWith(fields) => f.debug_tuple("RequiredWith").field(fields).finish(),
            Self::ProhibitedIf { field, value } => f
                .debug_struct("ProhibitedIf")
                .field("field", field)
                .field("value", value)
                .finish(),
            Self::Confirmed => f.write_str("Confirmed"),
            Self::Custom(_) => f.write_str("Custom(..)"),
        }
    }
}

impl Rule {
    /// Require this field when another field matches a value.
    ///
    /// String values match exactly. Boolean and numeric expectations also
    /// accept input that the request decoder can read as that scalar type.
    ///
    /// ```
    /// # async fn example() {
    /// use laravel::validation::{Rule, Rules};
    /// use serde_json::json;
    /// let rules = Rules::new().nullable("address")
    ///     .field("address", [Rule::required_if("delivery", "ship")]);
    /// assert!(rules.validate(json!({"delivery":"ship"}).as_object().unwrap()).await.is_err());
    /// # }
    /// ```
    pub fn required_if(field: impl Into<String>, value: impl Into<Value>) -> Self {
        Self::RequiredIf {
            field: field.into(),
            value: value.into(),
        }
    }

    /// Require this field when any of the named fields contains a nonempty value.
    pub fn required_with(fields: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self::RequiredWith(fields.into_iter().map(Into::into).collect())
    }

    /// Reject a nonempty value when another field matches a value.
    /// Comparison follows [`Rule::required_if`].
    pub fn prohibited_if(field: impl Into<String>, value: impl Into<Value>) -> Self {
        Self::ProhibitedIf {
            field: field.into(),
            value: value.into(),
        }
    }

    pub(super) fn stops_on_failure(&self) -> bool {
        matches!(self, Self::Required | Self::RequiredIf { .. } | Self::RequiredWith(_))
    }

    /// Wrap an application or package rule for use in a [`super::Rules`] builder.
    ///
    /// ```
    /// use laravel::validation::{Field, Rule, RuleError, Rules, ValidationRule};
    /// struct Available;
    /// impl ValidationRule for Available {
    ///     async fn validate(&self, _: &Field<'_>) -> Result<(), RuleError> { Ok(()) }
    /// }
    /// let rules = Rules::new().field("name", [Rule::Bail, Rule::String, Rule::custom(Available)]);
    /// ```
    pub fn custom(rule: impl ValidationRule + 'static) -> Self {
        Self::Custom(CustomRule(Arc::new(rule)))
    }
}

impl ValidationRule for Rule {
    async fn validate(&self, field: &Field<'_>) -> Result<(), RuleError> {
        use super::messages::Message;
        let failure = match self {
            Self::Bail => None,
            Self::Required => (!filled(field.value)).then(|| Message::new("required")),
            Self::String => (!field.value.is_some_and(Value::is_string)).then(|| Message::new("string")),
            Self::MaxLength(max) => match field.value.and_then(Value::as_str) {
                Some(text) => {
                    (text.chars().count() > *max).then(|| Message::new("max_length").with("max", max.to_string()))
                }
                None => Some(Message::new("string")),
            },
            Self::MinItems(min) => match collection_len(field.value) {
                Some(len) => (len < *min).then(|| Message::new("min_items").with("min", min.to_string())),
                None => Some(Message::new("array")),
            },
            Self::MaxItems(max) => match collection_len(field.value) {
                Some(len) => (len > *max).then(|| Message::new("max_items").with("max", max.to_string())),
                None => Some(Message::new("array")),
            },
            Self::Distinct => match collection(field.value) {
                Some(items) => {
                    let mut seen = HashSet::with_capacity(items.len());
                    items
                        .into_iter()
                        .any(|value| !seen.insert(JsonKey(value)))
                        .then(|| Message::new("distinct"))
                }
                None => Some(Message::new("array")),
            },
            Self::RequiredIf { field: other, value } => {
                (field.get(other).is_some_and(|actual| condition_matches(actual, value)) && !filled(field.value)).then(
                    || {
                        Message::new("required_if")
                            .with("other", field.other_label(other))
                            .with("value", display_value(field.get(other).unwrap_or(&Value::Null)))
                    },
                )
            }
            Self::RequiredWith(others) => (others.iter().any(|other| filled(field.get(other))) && !filled(field.value))
                .then(|| {
                    Message::new("required_with").with(
                        "values",
                        others
                            .iter()
                            .map(|other| field.other_label(other))
                            .collect::<Vec<_>>()
                            .join(" / "),
                    )
                }),
            Self::ProhibitedIf { field: other, value } => {
                (condition_matches(field.get(other).unwrap_or(&Value::Null), value) && filled(field.value)).then(|| {
                    Message::new("prohibited_if")
                        .with("other", field.other_label(other))
                        .with("value", display_value(field.get(other).unwrap_or(&Value::Null)))
                })
            }
            Self::Confirmed => {
                let confirmation = crate::http::input::get(field.input, &format!("{}_confirmation", field.name))
                    .unwrap_or(&Value::Null);
                (Some(confirmation) != field.value).then(|| Message::new("confirmed"))
            }
            Self::Custom(rule) => return rule.0.validate(field).await,
        };
        failure.map_or(Ok(()), |failure| Err(RuleError::invalid(field.message(&failure))))
    }

    fn implicit(&self) -> bool {
        match self {
            Self::Required | Self::RequiredIf { .. } | Self::RequiredWith(_) => true,
            Self::Custom(rule) => rule.0.implicit(),
            _ => false,
        }
    }
}

fn collection_len(value: Option<&Value>) -> Option<usize> {
    match value? {
        Value::Array(items) => Some(items.len()),
        Value::Object(items) => Some(items.len()),
        _ => None,
    }
}

fn collection(value: Option<&Value>) -> Option<Vec<&Value>> {
    match value? {
        Value::Array(items) => Some(items.iter().collect()),
        Value::Object(items) => Some(items.values().collect()),
        _ => None,
    }
}

fn display_value(value: &Value) -> String {
    match value {
        Value::Null => "empty".to_owned(),
        Value::Array(_) | Value::Object(_) => "array".to_owned(),
        Value::String(value) => value.clone(),
        _ => value.to_string(),
    }
}

// Parse only the expected scalar type, using the request decoder's existing
// form conversions. Failed decoding never contributes a recovery value.
fn condition_matches(actual: &Value, expected: &Value) -> bool {
    match expected {
        Value::Bool(expected) => crate::http::typed::deserialize::<bool>(actual, &[]).ok() == Some(*expected),
        Value::Number(expected) if expected.is_i64() => {
            crate::http::typed::deserialize::<i64>(actual, &[]).ok() == expected.as_i64()
        }
        Value::Number(expected) if expected.is_u64() => {
            crate::http::typed::deserialize::<u64>(actual, &[]).ok() == expected.as_u64()
        }
        Value::Number(expected) => crate::http::typed::deserialize::<f64>(actual, &[]).ok() == expected.as_f64(),
        _ => actual == expected,
    }
}

// Hash JSON objects independent of their key order, as Value's equality does.
struct JsonKey<'a>(&'a Value);

impl PartialEq for JsonKey<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}
impl Eq for JsonKey<'_> {}
impl Hash for JsonKey<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        match self.0 {
            Value::Null => 0_u8.hash(state),
            Value::Bool(value) => {
                1_u8.hash(state);
                value.hash(state);
            }
            Value::Number(value) => {
                2_u8.hash(state);
                if value.is_f64() && value.as_f64() == Some(0.0) {
                    "0.0".hash(state);
                } else {
                    value.to_string().hash(state);
                }
            }
            Value::String(value) => {
                3_u8.hash(state);
                value.hash(state);
            }
            Value::Array(values) => {
                4_u8.hash(state);
                values.len().hash(state);
                for value in values {
                    JsonKey(value).hash(state);
                }
            }
            Value::Object(values) => {
                5_u8.hash(state);
                values.len().hash(state);
                let mut entries: Vec<_> = values.iter().collect();
                entries.sort_unstable_by_key(|(key, _)| *key);
                for (key, value) in entries {
                    key.hash(state);
                    JsonKey(value).hash(state);
                }
            }
        }
    }
}

/// An opaque custom rule, created by [`Rule::custom`].
///
/// Use the constructor with a [`ValidationRule`] implementation; it stores
/// the rule and its async future behind the built-in rule enum.
#[derive(Clone)]
pub struct CustomRule(Arc<dyn ErasedRule>);

trait ErasedRule: Send + Sync {
    fn validate<'a>(&'a self, field: &'a Field<'_>) -> BoxFuture<'a, Result<(), RuleError>>;
    fn implicit(&self) -> bool;
}

impl<T: ValidationRule> ErasedRule for T {
    fn validate<'a>(&'a self, field: &'a Field<'_>) -> BoxFuture<'a, Result<(), RuleError>> {
        Box::pin(ValidationRule::validate(self, field))
    }

    fn implicit(&self) -> bool {
        ValidationRule::implicit(self)
    }
}
