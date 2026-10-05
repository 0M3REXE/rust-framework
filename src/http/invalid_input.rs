//! Input that isn't valid, by field.

use std::fmt;

use indexmap::IndexMap;
use serde::Serialize;

/// The request's input isn't valid: messages by field, such as
/// `user.email`. It responds with a `422 Unprocessable Content`, and as
/// JSON in PHP Laravel's shape:
///
/// ```json
/// { "message": "The email field is required.", "errors": { "email": ["The email field is required."] } }
/// ```
///
/// [`Request::parse`](crate::Request::parse) fails with one, naming the
/// field that didn't fit.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct InvalidInput {
    errors: IndexMap<String, Vec<String>>,
}

impl InvalidInput {
    /// No errors yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a message for a field.
    #[must_use]
    pub fn with(mut self, field: impl Into<String>, message: impl Into<String>) -> Self {
        self.add(field, message);
        self
    }

    /// Add a message for a field.
    pub fn add(&mut self, field: impl Into<String>, message: impl Into<String>) -> &mut Self {
        self.errors.entry(field.into()).or_default().push(message.into());
        self
    }

    /// The messages, by field, in the order they were added.
    pub fn errors(&self) -> &IndexMap<String, Vec<String>> {
        &self.errors
    }

    /// Whether there are no errors.
    pub fn is_empty(&self) -> bool {
        self.errors.is_empty()
    }
}

/// The first message, and how many more there are, as PHP Laravel says it:
/// "The name field is required. (and 1 more error)".
impl fmt::Display for InvalidInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut messages = self.errors.values().flatten();
        let Some(first) = messages.next() else {
            return f.write_str("The given data was invalid.");
        };

        f.write_str(first)?;
        match messages.count() {
            0 => Ok(()),
            1 => f.write_str(" (and 1 more error)"),
            more => write!(f, " (and {more} more errors)"),
        }
    }
}

impl std::error::Error for InvalidInput {}

/// The input error for a value that didn't deserialize: the field it
/// failed at, as a dot-notation path, and what was wrong with it.
pub(crate) fn from_deserialize(error: &serde_path_to_error::Error<serde_json::Error>) -> InvalidInput {
    let mut path: Vec<String> = error
        .path()
        .iter()
        .filter_map(|segment| match segment {
            serde_path_to_error::Segment::Seq { index } => Some(index.to_string()),
            serde_path_to_error::Segment::Map { key } => Some(key.clone()),
            serde_path_to_error::Segment::Enum { variant } => Some(variant.clone()),
            serde_path_to_error::Segment::Unknown => None,
        })
        .collect();

    let message = error.inner().to_string();

    // serde reports a missing field at its parent, naming the field.
    let message = match missing_field(&message) {
        Some(field) => {
            path.push(field.to_owned());
            format!("The {} field is required.", field.replace('_', " "))
        }
        None => message,
    };

    let field = if path.is_empty() {
        "input".to_owned()
    } else {
        path.join(".")
    };

    InvalidInput::new().with(field, message)
}

fn missing_field(message: &str) -> Option<&str> {
    message.strip_prefix("missing field `")?.split('`').next()
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;
    use serde_json::json;

    use super::*;

    #[derive(Debug, Deserialize)]
    #[expect(dead_code, reason = "only deserialized")]
    struct NewUser {
        name: String,
        email_address: String,
        age: u8,
    }

    fn invalid(input: serde_json::Value) -> InvalidInput {
        let error = serde_path_to_error::deserialize::<_, NewUser>(input).unwrap_err();
        from_deserialize(&error)
    }

    #[test]
    fn missing_fields_are_required() {
        assert_eq!(
            invalid(json!({ "name": "Taylor", "age": 40 })),
            InvalidInput::new().with("email_address", "The email address field is required.")
        );
    }

    #[test]
    fn wrong_values_name_their_field() {
        let input = invalid(json!({ "name": "Taylor", "email_address": "t@l.com", "age": "forty" }));

        assert_eq!(input.errors().keys().collect::<Vec<_>>(), ["age"]);
    }

    #[test]
    fn messages_say_how_many_more_there_are() {
        let input = InvalidInput::new()
            .with("name", "The name field is required.")
            .with("email", "The email field is required.")
            .with("email", "The email must be valid.");

        assert_eq!(input.to_string(), "The name field is required. (and 2 more errors)");
    }
}
