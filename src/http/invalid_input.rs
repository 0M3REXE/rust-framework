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
/// [`Request::parse`](crate::Request::parse) fails with one, naming every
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_say_how_many_more_there_are() {
        let input = InvalidInput::new()
            .with("name", "The name field is required.")
            .with("email", "The email field is required.")
            .with("email", "The email must be valid.");

        assert_eq!(input.to_string(), "The name field is required. (and 2 more errors)");
    }
}
