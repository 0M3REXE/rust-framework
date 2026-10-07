use std::collections::{HashSet, VecDeque};
use std::fmt;
use std::future::IntoFuture;
use std::io::{self, IsTerminal};
use std::sync::Arc;

use futures_util::future::BoxFuture;

use super::Console;

/// A prompt could not obtain an answer.
#[derive(Debug, thiserror::Error)]
pub enum PromptError {
    /// The user dismissed the prompt.
    #[error("Prompt cancelled.")]
    Cancelled,
    /// No interactive terminal or explicit default was available.
    #[error("Cannot ask {0:?} without an interactive terminal. Supply a default or command-line input.")]
    NonInteractive(String),
    /// A choice prompt had no options or an invalid default or scripted answer.
    #[error("Invalid choice for {0:?}: {1}")]
    InvalidChoice(String, String),
    /// An answer failed validation.
    #[error("Invalid answer for {0:?}: {1}")]
    InvalidAnswer(String, String),
    /// A builder option does not apply to this prompt.
    #[error("Invalid prompt {0:?}: {1}")]
    InvalidConfiguration(String, String),
    /// Reading or rendering the prompt failed.
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// A source of text autocomplete suggestions. Suggestions do not restrict the answer.
///
/// Use a vector, an array, or a synchronous closure. Closures run on the prompt's
/// blocking worker and should return promptly.
///
/// ```no_run
/// # async fn example(console: &mut laravel::console::Console) -> laravel::Result<()> {
/// let language = console.ask("Language?").autocomplete(["Rust", "PHP"]).await?;
/// let name = console.ask("Name?").autocomplete(|query: &str| vec![format!("{query} Smith")]).await?;
/// # Ok(()) }
/// ```
pub trait Suggest: Send + Sync + 'static {
    /// Return suggestions for the current input.
    fn suggest(&self, input: &str) -> Vec<String>;
}

impl<S: AsRef<str> + Send + Sync + 'static> Suggest for Vec<S> {
    fn suggest(&self, input: &str) -> Vec<String> {
        let values: Vec<String> = self.iter().map(|value| value.as_ref().to_owned()).collect();
        cliclack::Suggest::suggest(&values, input)
    }
}

impl<S: AsRef<str> + Send + Sync + 'static, const N: usize> Suggest for [S; N] {
    fn suggest(&self, input: &str) -> Vec<String> {
        let values: Vec<String> = self.iter().map(|value| value.as_ref().to_owned()).collect();
        cliclack::Suggest::suggest(&values, input)
    }
}

impl<F: Fn(&str) -> Vec<String> + Send + Sync + 'static> Suggest for F {
    fn suggest(&self, input: &str) -> Vec<String> {
        self(input)
    }
}

/// A menu option with a stored string value, display label and optional hint.
///
/// Plain strings passed to `choice` or `multiselect` use the same value and label.
/// Defaults, validation and scripted answers always use the stored value.
///
/// ```no_run
/// # async fn example(console: &mut laravel::console::Console) -> laravel::Result<()> {
/// use laravel::console::Choice;
/// let environment = console.choice("Environment?", [
///     Choice::new("production", "Production").hint("Live customer traffic"),
///     Choice::new("staging", "Staging").hint("Testing environment"),
/// ]).default("staging").await?;
/// # Ok(()) }
/// ```
#[derive(Clone, Debug)]
pub struct Choice {
    value: String,
    label: String,
    hint: String,
}

impl Choice {
    /// Create an option whose returned value differs from its visible label.
    pub fn new(value: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            value: value.into(),
            label: label.into(),
            hint: String::new(),
        }
    }

    /// Show additional information alongside this option.
    #[must_use = "use the returned builder"]
    pub fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = hint.into();
        self
    }
}

impl<S: AsRef<str>> From<S> for Choice {
    fn from(value: S) -> Self {
        Self::new(value.as_ref(), value.as_ref())
    }
}

type Validator = Arc<dyn Fn(&Answer) -> Result<(), String> + Send + Sync>;

#[derive(Default)]
struct Options {
    required: bool,
    searchable: bool,
    multiline: bool,
    placeholder: Option<String>,
    suggestions: Option<Arc<dyn Suggest>>,
    validator: Option<Validator>,
}

/// An awaitable prompt created by [`Console`]. Configure it before awaiting.
///
/// Prompts use stderr and a blocking worker. Without a terminal, or with
/// `--no-interaction`, an explicit default is required. Tests can supply scripted
/// answers. Ctrl+C cancels; Escape dismisses visible autocomplete suggestions,
/// previews multiline editing, or cancels the prompt. Propagating [`PromptError::Cancelled`] from a command
/// exits with `130`. Default answers and scripted answers are validated.
#[must_use = "a prompt does nothing unless awaited"]
pub struct Prompt<'a, T> {
    console: &'a mut Console,
    question: String,
    kind: Question,
    default: Option<Answer>,
    decode: fn(Answer) -> T,
    value: fn(&Answer) -> &T,
    options: Options,
}

impl<T> fmt::Debug for Prompt<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Prompt")
            .field("question", &self.question)
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
pub(super) enum Question {
    Text,
    Password,
    Confirmation,
    Choice(Vec<Choice>),
    Multiselect(Vec<Choice>),
}

pub(crate) enum Answer {
    Text(String),
    Secret(String),
    Confirmation(bool),
    Multiple(Vec<String>),
}

impl fmt::Debug for Answer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text(value) => f.debug_tuple("Text").field(value).finish(),
            Self::Secret(_) => f.write_str("Secret([redacted])"),
            Self::Confirmation(value) => f.debug_tuple("Confirmation").field(value).finish(),
            Self::Multiple(value) => f.debug_tuple("Multiple").field(value).finish(),
        }
    }
}

#[derive(Debug)]
pub(crate) enum ExpectedKind {
    Text,
    Password,
    Confirmation,
    Choice,
    Multiselect,
}

pub(crate) struct ExpectedPrompt {
    pub question: String,
    pub kind: ExpectedKind,
    pub answer: Answer,
}

impl fmt::Debug for ExpectedPrompt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExpectedPrompt")
            .field("question", &self.question)
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
pub(super) enum Interaction {
    Terminal,
    Disabled,
    Scripted {
        expected: VecDeque<ExpectedPrompt>,
        failures: Vec<String>,
    },
}

impl<'a, T> Prompt<'a, T> {
    fn new(
        console: &'a mut Console,
        question: String,
        kind: Question,
        decode: fn(Answer) -> T,
        value: fn(&Answer) -> &T,
    ) -> Self {
        Self {
            console,
            question,
            kind,
            default: None,
            decode,
            value,
            options: Options::default(),
        }
    }

    /// Require nonempty text or at least one selection. Defaults to false.
    ///
    /// ```no_run
    /// # async fn example(console: &mut laravel::console::Console) -> laravel::Result<()> {
    /// let name = console.ask("Name?").required(true).await?;
    /// # Ok(()) }
    /// ```
    #[must_use = "use the returned builder"]
    pub fn required(mut self, required: bool) -> Self {
        self.options.required = required;
        self
    }

    /// Enable filtering by typing in a choice or multiselect menu.
    /// Returns a configuration error when awaited on another prompt type.
    ///
    /// ```no_run
    /// # async fn example(console: &mut laravel::console::Console) -> laravel::Result<()> {
    /// let role = console.choice("Role?", ["admin", "editor"]).searchable().await?;
    /// # Ok(()) }
    /// ```
    #[must_use = "use the returned builder"]
    pub fn searchable(mut self) -> Self {
        self.options.searchable = true;
        self
    }

    /// Validate submitted input. Invalid terminal answers can be corrected;
    /// invalid scripted answers fail the test, and invalid defaults return an error.
    /// Validators must not include passwords in their error messages.
    ///
    /// ```no_run
    /// # async fn example(console: &mut laravel::console::Console) -> laravel::Result<()> {
    /// let name = console.ask("Name?").validate(|name: &String| {
    ///     if name.trim().is_empty() { Err("Enter a name.") } else { Ok(()) }
    /// }).await?;
    /// # Ok(()) }
    /// ```
    #[must_use = "use the returned builder"]
    pub fn validate<F, E>(mut self, validator: F) -> Self
    where
        F: Fn(&T) -> Result<(), E> + Send + Sync + 'static,
        E: ToString,
        T: 'static,
    {
        let value = self.value;
        self.options.validator = Some(Arc::new(move |answer| {
            validator(value(answer)).map_err(|error| error.to_string())
        }));
        self
    }
}

impl Prompt<'_, String> {
    pub(super) fn text(console: &mut Console, question: String, kind: Question) -> Prompt<'_, String> {
        Prompt::new(console, question, kind, Answer::text, Answer::text_ref)
    }

    /// Use this value on Enter, or when interaction is disabled.
    /// A choice's default must appear in its options. Password defaults stay hidden.
    #[must_use = "use the returned builder"]
    pub fn default(mut self, value: impl Into<String>) -> Self {
        self.default = Some(if matches!(self.kind, Question::Password) {
            Answer::Secret(value.into())
        } else {
            Answer::Text(value.into())
        });
        self
    }

    /// Enable multiline editing for `ask`. Enter inserts a newline; Escape
    /// opens a preview, then Enter submits. Typing resumes editing.
    /// Returns a configuration error for passwords or choice menus.
    ///
    /// ```no_run
    /// # async fn example(console: &mut laravel::console::Console) -> laravel::Result<()> {
    /// let description = console.ask("Description?").multiline().required(true).await?;
    /// # Ok(()) }
    /// ```
    #[must_use = "use the returned builder"]
    pub fn multiline(mut self) -> Self {
        self.options.multiline = true;
        self
    }

    /// Display a text input hint. The hint is not a default answer.
    /// Only supported by `ask`.
    ///
    /// ```no_run
    /// # async fn example(console: &mut laravel::console::Console) -> laravel::Result<()> {
    /// let email = console.ask("Email?").placeholder("you@example.com").await?;
    /// # Ok(()) }
    /// ```
    #[must_use = "use the returned builder"]
    pub fn placeholder(mut self, placeholder: impl Into<String>) -> Self {
        self.options.placeholder = Some(placeholder.into());
        self
    }

    /// Suggest text from an array, vector, or closure. Only supported by `ask`.
    /// Down selects a suggestion, Tab accepts it, and Enter submits the answer.
    /// See [`Suggest`] for examples.
    #[must_use = "use the returned builder"]
    pub fn autocomplete(mut self, suggestions: impl Suggest) -> Self {
        self.options.suggestions = Some(Arc::new(suggestions));
        self
    }
}

impl Prompt<'_, bool> {
    pub(super) fn confirmation(console: &mut Console, question: String) -> Prompt<'_, bool> {
        Prompt::new(
            console,
            question,
            Question::Confirmation,
            Answer::confirmation,
            Answer::confirmation_ref,
        )
    }

    /// Use this answer on Enter, or when interaction is disabled.
    #[must_use = "use the returned builder"]
    pub fn default(mut self, value: bool) -> Self {
        self.default = Some(Answer::Confirmation(value));
        self
    }
}

impl Prompt<'_, Vec<String>> {
    pub(super) fn multiple(console: &mut Console, question: String, choices: Vec<Choice>) -> Prompt<'_, Vec<String>> {
        Prompt::new(
            console,
            question,
            Question::Multiselect(choices),
            Answer::multiple,
            Answer::multiple_ref,
        )
    }

    /// Initially select these values, or use them when interaction is disabled.
    /// Every value must appear in the choices. An empty array explicitly selects none.
    ///
    /// ```no_run
    /// # async fn example(console: &mut laravel::console::Console) -> laravel::Result<()> {
    /// let roles = console.multiselect("Roles?", ["admin", "editor"]).default(["editor"]).await?;
    /// # Ok(()) }
    /// ```
    #[must_use = "use the returned builder"]
    pub fn default<I, S>(mut self, values: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        self.default = Some(Answer::Multiple(
            values.into_iter().map(|value| value.as_ref().to_owned()).collect(),
        ));
        self
    }
}

impl<'a, T: Send + 'a> IntoFuture for Prompt<'a, T> {
    type Output = Result<T, PromptError>;
    type IntoFuture = BoxFuture<'a, Self::Output>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(async move {
            self.console.questions.push(self.question.clone());
            self.kind.configuration(&self.question, &self.options)?;
            self.kind.validate_choices(&self.question, self.default.as_ref())?;
            let scripted =
                !self.console.no_interaction && matches!(self.console.interaction, Interaction::Scripted { .. });
            let answer = if self.console.no_interaction {
                self.default
                    .ok_or_else(|| PromptError::NonInteractive(self.question.clone()))?
            } else {
                match &mut self.console.interaction {
                    Interaction::Scripted { expected, failures } => {
                        if !expected.front().is_some_and(|expected| {
                            self.question == expected.question && self.kind.matches(&expected.kind)
                        }) {
                            let message = format!(
                                "Unexpected prompt {:?} ({:?}); next expectation: {:?}",
                                self.question,
                                self.kind,
                                expected.front()
                            );
                            failures.push(message.clone());
                            return Err(PromptError::Io(io::Error::other(message)));
                        }
                        expected.pop_front().expect("the expectation was checked").answer
                    }
                    Interaction::Terminal if io::stdin().is_terminal() && io::stderr().is_terminal() => {
                        let question = self.question;
                        let context = crate::context::Context::current();
                        let answer = tokio::task::spawn_blocking(move || {
                            let run = || interact(&question, &self.kind, self.default, &self.options);
                            match context {
                                Some(context) => context.sync_scope(run),
                                None => run(),
                            }
                        })
                        .await
                        .map_err(|error| io::Error::other(format!("Prompt worker failed: {error}")))??;
                        return Ok((self.decode)(answer));
                    }
                    Interaction::Terminal | Interaction::Disabled => self
                        .default
                        .ok_or_else(|| PromptError::NonInteractive(self.question.clone()))?,
                }
            };
            let validation = self.kind.validate_choices(&self.question, Some(&answer));
            let answer = self.kind.normalize(answer);
            if let Err(error) = validation.and_then(|()| self.options.validate(&self.question, &answer)) {
                if scripted && let Interaction::Scripted { failures, .. } = &mut self.console.interaction {
                    failures.push(error.to_string());
                }
                return Err(error);
            }
            Ok((self.decode)(answer))
        })
    }
}

impl Question {
    fn normalize(&self, answer: Answer) -> Answer {
        match (self, answer) {
            (Self::Multiselect(choices), Answer::Multiple(values)) => Answer::Multiple(
                choices
                    .iter()
                    .filter(|choice| values.contains(&choice.value))
                    .map(|choice| choice.value.clone())
                    .collect(),
            ),
            (_, answer) => answer,
        }
    }

    fn matches(&self, expected: &ExpectedKind) -> bool {
        matches!(
            (self, expected),
            (Self::Text, ExpectedKind::Text)
                | (Self::Password, ExpectedKind::Password)
                | (Self::Confirmation, ExpectedKind::Confirmation)
                | (Self::Choice(_), ExpectedKind::Choice)
                | (Self::Multiselect(_), ExpectedKind::Multiselect)
        )
    }

    fn configuration(&self, question: &str, options: &Options) -> Result<(), PromptError> {
        if options.searchable && !matches!(self, Self::Choice(_) | Self::Multiselect(_)) {
            return Err(PromptError::InvalidConfiguration(
                question.to_owned(),
                "search is only available for choice menus".to_owned(),
            ));
        }
        if (options.placeholder.is_some() || options.suggestions.is_some()) && !matches!(self, Self::Text) {
            return Err(PromptError::InvalidConfiguration(
                question.to_owned(),
                "placeholder and autocomplete are only available for text input".to_owned(),
            ));
        }
        if options.multiline && !matches!(self, Self::Text) {
            return Err(PromptError::InvalidConfiguration(
                question.to_owned(),
                "multiline is only available for text input".to_owned(),
            ));
        }
        if options.multiline && options.suggestions.is_some() {
            return Err(PromptError::InvalidConfiguration(
                question.to_owned(),
                "multiline input cannot use autocomplete".to_owned(),
            ));
        }
        Ok(())
    }

    fn validate_choices(&self, question: &str, answer: Option<&Answer>) -> Result<(), PromptError> {
        let choices = match self {
            Self::Choice(choices) | Self::Multiselect(choices) => choices,
            _ => return Ok(()),
        };
        let invalid = |message: String| PromptError::InvalidChoice(question.to_owned(), message);
        if choices.is_empty() {
            return Err(invalid("provide at least one option".to_owned()));
        }
        if choices.iter().map(|choice| &choice.value).collect::<HashSet<_>>().len() != choices.len() {
            return Err(invalid("provide unique option values".to_owned()));
        }
        let values: &[String] = match answer {
            Some(Answer::Text(value)) => std::slice::from_ref(value),
            Some(Answer::Multiple(values)) => values,
            _ => return Ok(()),
        };
        for (index, value) in values.iter().enumerate() {
            if !choices.iter().any(|choice| &choice.value == value) {
                return Err(invalid(format!("{value:?} is not an option")));
            }
            if values[..index].contains(value) {
                return Err(invalid(format!("{value:?} was selected more than once")));
            }
        }
        Ok(())
    }
}

impl Options {
    fn validate(&self, question: &str, answer: &Answer) -> Result<(), PromptError> {
        let empty = match answer {
            Answer::Text(value) | Answer::Secret(value) => value.trim().is_empty(),
            Answer::Multiple(values) => values.is_empty(),
            Answer::Confirmation(_) => false,
        };
        if self.required && empty {
            return Err(PromptError::InvalidAnswer(
                question.to_owned(),
                "Input required".to_owned(),
            ));
        }
        if let Some(validator) = &self.validator {
            validator(answer).map_err(|error| PromptError::InvalidAnswer(question.to_owned(), error))?;
        }
        Ok(())
    }
}

fn interact(
    question: &str,
    kind: &Question,
    mut default: Option<Answer>,
    options: &Options,
) -> Result<Answer, PromptError> {
    // Cliclack restores the cursor on normal returns; callbacks can also unwind.
    let _cursor = PromptCursor(console::Term::stderr());
    loop {
        let height = usize::from(console::Term::stderr().size().0.saturating_sub(4).max(1));
        let result = match kind {
            Question::Text | Question::Password => {
                let validator = options.validator.clone();
                let required = options.required;
                let password = matches!(kind, Question::Password);
                let fallback = match &default {
                    Some(Answer::Text(value) | Answer::Secret(value)) => Some(value.clone()),
                    _ => None,
                };
                let validate = move |value: &String| -> Result<(), String> {
                    let value = if value.is_empty() {
                        fallback.as_ref().unwrap_or(value)
                    } else {
                        value
                    };
                    if required && value.trim().is_empty() {
                        return Err("Input required".to_owned());
                    }
                    let answer = if password {
                        Answer::Secret(value.clone())
                    } else {
                        Answer::Text(value.clone())
                    };
                    validator.as_ref().map_or(Ok(()), |validator| validator(&answer))
                };
                if password {
                    cliclack::password(question)
                        .mask('▪')
                        .allow_empty()
                        .validate(validate)
                        .interact()
                        .map(|value| {
                            if value.is_empty() {
                                default.take().unwrap_or(Answer::Secret(value))
                            } else {
                                Answer::Secret(value)
                            }
                        })
                } else {
                    let mut prompt = cliclack::input(question).required(false).validate(validate);
                    if options.multiline {
                        prompt = prompt.multiline();
                    }
                    if let Some(Answer::Text(default)) = &default {
                        prompt = prompt.default_input(default);
                    }
                    if let Some(placeholder) = &options.placeholder {
                        prompt = prompt.placeholder(placeholder);
                    }
                    if let Some(suggestions) = &options.suggestions {
                        let suggestions = Arc::clone(suggestions);
                        prompt = prompt.autocomplete(move |input: &str| suggestions.suggest(input));
                    }
                    prompt.interact::<String>().map(Answer::Text)
                }
            }
            Question::Confirmation => {
                let mut prompt = cliclack::confirm(question);
                if let Some(Answer::Confirmation(default)) = &default {
                    prompt = prompt.initial_value(*default);
                }
                prompt.interact().map(Answer::Confirmation)
            }
            Question::Choice(choices) => {
                let mut prompt = cliclack::select(question).max_rows(height);
                if options.searchable {
                    prompt = prompt.filter_mode();
                }
                for choice in choices {
                    prompt = prompt.item(choice.value.clone(), &choice.label, &choice.hint);
                }
                if let Some(Answer::Text(default)) = &default {
                    prompt = prompt.initial_value(default.clone());
                }
                prompt.interact().map(Answer::Text)
            }
            Question::Multiselect(choices) => {
                let mut prompt = cliclack::multiselect(question)
                    .max_rows(height)
                    .required(options.required);
                if options.searchable {
                    prompt = prompt.filter_mode();
                }
                for choice in choices {
                    prompt = prompt.item(choice.value.clone(), &choice.label, &choice.hint);
                }
                if let Some(Answer::Multiple(default)) = &default {
                    prompt = prompt.initial_values(default.clone());
                }
                prompt.interact().map(Answer::Multiple)
            }
        };
        let answer = result.map_err(|error| {
            if error.kind() == io::ErrorKind::Interrupted {
                PromptError::Cancelled
            } else {
                PromptError::Io(error)
            }
        })?;
        // Text and password validators run inside the prompt, before submission.
        if matches!(kind, Question::Text | Question::Password) {
            return Ok(answer);
        }
        match options.validate(question, &answer) {
            Ok(()) => return Ok(answer),
            Err(error) => {
                cliclack::log::warning(error.to_string())?;
                default = Some(answer);
            }
        }
    }
}

struct PromptCursor(console::Term);

impl Drop for PromptCursor {
    fn drop(&mut self) {
        let _ = self.0.show_cursor();
    }
}

impl Console {
    pub(crate) fn expect_prompts(&mut self, expected: Vec<ExpectedPrompt>) {
        if !expected.is_empty() {
            self.interaction = Interaction::Scripted {
                expected: expected.into(),
                failures: Vec::new(),
            };
        }
    }

    pub(crate) fn verify_prompts(&self) {
        if let Interaction::Scripted { expected, failures } = &self.interaction {
            assert!(failures.is_empty(), "{}", failures.join("\n"));
            assert!(
                expected.is_empty(),
                "The command did not ask these expected prompts: {expected:?}"
            );
        }
    }
}

impl Answer {
    pub(super) fn text(self) -> String {
        match self {
            Self::Text(value) | Self::Secret(value) => value,
            _ => unreachable!("the prompt validates answer types"),
        }
    }
    fn text_ref(&self) -> &String {
        match self {
            Self::Text(value) | Self::Secret(value) => value,
            _ => unreachable!("the prompt validates answer types"),
        }
    }
    pub(super) fn confirmation(self) -> bool {
        match self {
            Self::Confirmation(value) => value,
            _ => unreachable!("the prompt validates answer types"),
        }
    }
    fn confirmation_ref(&self) -> &bool {
        match self {
            Self::Confirmation(value) => value,
            _ => unreachable!("the prompt validates answer types"),
        }
    }
    fn multiple(self) -> Vec<String> {
        match self {
            Self::Multiple(value) => value,
            _ => unreachable!("the prompt validates answer types"),
        }
    }
    fn multiple_ref(&self) -> &Vec<String> {
        match self {
            Self::Multiple(value) => value,
            _ => unreachable!("the prompt validates answer types"),
        }
    }
}
