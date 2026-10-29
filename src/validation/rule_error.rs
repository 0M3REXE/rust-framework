/// A custom validation message template and its placeholder replacements.
///
/// Pass a message to [`super::Field::reject`] to fill in field labels and apply
/// a named rule's message override. Replacement values are never interpolated again.
///
/// ```
/// use laravel::validation::Message;
/// let message = Message::new("The :attribute must contain :prefix.")
///     .with("prefix", "+44");
/// ```
#[derive(Clone, Debug)]
pub struct Message {
    pub(super) template: String,
    pub(super) replacements: Vec<(&'static str, String)>,
}

impl Message {
    /// Set the default message template.
    pub fn new(template: impl Into<String>) -> Self {
        Self {
            template: template.into(),
            replacements: Vec::new(),
        }
    }

    /// Supply a placeholder without its leading colon. The first value wins for repeated names.
    ///
    /// Field placeholders `attribute`, `Attribute`, `ATTRIBUTE`, `index`, and `position`
    /// are reserved and cannot be overridden.
    #[must_use]
    pub fn with(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.replacements.push((name, value.into()));
        self
    }
}

impl From<&str> for Message {
    fn from(template: &str) -> Self {
        Self::new(template)
    }
}

impl From<String> for Message {
    fn from(template: String) -> Self {
        Self::new(template)
    }
}

/// A custom rule's field failure or an error while performing its check.
///
/// Use [`RuleError::invalid`] for invalid input. Service and I/O errors use
/// `?`, including [`laravel::Result`](crate::Result) failures from the database
/// or cache. Those errors abort validation and reach the application's exception
/// handler with their original status, headers and location.
///
/// ```
/// use laravel::validation::{Field, RuleError, ValidationRule};
/// struct Allowed;
/// impl ValidationRule for Allowed {
///     async fn validate(&self, field: &Field<'_>) -> Result<(), RuleError> {
///         if field.value.and_then(|value| value.as_str()) == Some("allowed") {
///             Ok(())
///         } else {
///             Err(RuleError::invalid("This value is unavailable."))
///         }
///     }
/// }
/// ```
#[derive(Debug)]
pub enum RuleError {
    /// A literal message attached to the submitted field.
    Invalid(String),
    /// An operational failure, such as an unavailable database.
    Failed(crate::Error),
}

impl RuleError {
    /// Reject the field with a literal message.
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::Invalid(message.into())
    }
}

/// Anything `?` converts into [`laravel::Error`](crate::Error): any error type,
/// `anyhow::Error`, and `laravel::Error` itself.
impl<E> From<E> for RuleError
where
    crate::Error: From<E>,
{
    #[track_caller]
    fn from(error: E) -> Self {
        Self::Failed(crate::Error::from(error))
    }
}
