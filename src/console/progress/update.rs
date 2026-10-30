use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use cliclack::Theme;

use crate::console::markup::Colors;
use crate::console::theme::ConsoleTheme;

/// Updates the presentation of an automatically advanced progress bar.
///
/// `Console::progress_each` passes an updater by value to each callback, so the
/// updater can move into an async block. `progress_each` controls advancing and
/// finishing. Updates have no effect after the bar finishes, fails or is cancelled.
///
/// ```no_run
/// # async fn example(console: &mut laravel::console::Console) -> laravel::Result<()> {
/// console.progress_each("Importing records", ["users", "orders"], |name, mut progress| async move {
///     progress.message(format!("Importing {name}")).hint("Please wait...");
///     tokio::task::yield_now().await;
///     Ok(())
/// }).await?;
/// # Ok(()) }
/// ```
pub struct ProgressUpdate {
    state: Arc<State>,
}

struct State {
    display: Option<cliclack::ProgressBar>,
    length: Option<u64>,
    position: AtomicU64,
    presentation: Mutex<Presentation>,
}

struct Presentation {
    message: String,
    hint: String,
    active: bool,
}

impl ProgressUpdate {
    pub(super) fn new(display: Option<cliclack::ProgressBar>, length: Option<u64>, message: String) -> Self {
        Self {
            state: Arc::new(State {
                display,
                length,
                position: AtomicU64::new(0),
                presentation: Mutex::new(Presentation {
                    message,
                    hint: String::new(),
                    active: true,
                }),
            }),
        }
    }

    pub(super) fn copy(&self) -> Self {
        Self {
            state: Arc::clone(&self.state),
        }
    }

    /// Update the active label and return this updater for chaining.
    /// Captured and redirected output still writes only start and finish lines.
    pub fn message(&mut self, message: impl Into<String>) -> &mut Self {
        self.update(Some(message.into()), None);
        self
    }

    /// Display a subdued hint below the progress bar. An empty string clears it.
    /// See [`ProgressUpdate`] for a chaining example.
    pub fn hint(&mut self, hint: impl Into<String>) -> &mut Self {
        self.update(None, Some(hint.into()));
        self
    }

    /// The current completed count. At callback entry, this excludes the current item.
    #[must_use]
    pub fn position(&self) -> u64 {
        self.state.position.load(Ordering::Relaxed)
    }

    /// The total number of items, or `None` for a spinner.
    #[must_use]
    pub fn length(&self) -> Option<u64> {
        self.state.length
    }

    fn update(&self, message: Option<String>, hint: Option<String>) {
        // Restart the display under the lock, so it can't restart after `close` finished it...
        let mut presentation = self.presentation();
        if !presentation.active {
            return;
        }
        if let Some(message) = message {
            presentation.message = message;
        }
        if let Some(hint) = hint {
            presentation.hint = hint;
        }

        if let Some(display) = &self.state.display {
            display
                .clone()
                .with_template(&self.template(&presentation.hint))
                .start(&presentation.message);
        }
    }

    fn template(&self, hint: &str) -> String {
        let mut template = match self.state.length {
            Some(_) => ConsoleTheme.default_progress_template(),
            None => ConsoleTheme.default_spinner_template(),
        };

        if !hint.is_empty() {
            let hint = console::Style::new()
                .dim()
                .force_styling(Colors::stderr() != Colors::Plain)
                .apply_to(hint)
                .to_string();
            // Hints are literal template text, so braces must not become indicatif fields...
            let hint = hint.replace('{', "{{").replace('}', "}}");
            let hint = hint
                .lines()
                .map(|line| format!("  {line}"))
                .collect::<Vec<_>>()
                .join("\n");
            template.push('\n');
            template.push_str(&hint);
        }

        template
    }

    fn presentation(&self) -> MutexGuard<'_, Presentation> {
        self.state.presentation.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn advance(&self, amount: u64) {
        if let Some(length) = self.state.length {
            let position = self.position().saturating_add(amount).min(length);
            self.state.position.store(position, Ordering::Relaxed);
            if let Some(display) = &self.state.display {
                display.set_position(position);
            }
        }
    }

    pub(super) fn current_message(&self) -> String {
        self.presentation().message.clone()
    }

    /// End updates, returning whether they were still active.
    pub(super) fn close(&self) -> bool {
        std::mem::replace(&mut self.presentation().active, false)
    }

    pub(super) fn display(&self) -> Option<&cliclack::ProgressBar> {
        self.state.display.as_ref()
    }
}

impl std::fmt::Debug for ProgressUpdate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (message, hint) = {
            let presentation = self.presentation();
            (presentation.message.clone(), presentation.hint.clone())
        };

        f.debug_struct("ProgressUpdate")
            .field("message", &message)
            .field("hint", &hint)
            .field("position", &self.position())
            .field("length", &self.length())
            .finish_non_exhaustive()
    }
}
