use std::io;

use super::Console;
use super::output::color_allowed;

/// A scoped spinner or progress bar, writing to stderr.
///
/// Finish with `finish`, `cancel`, or `fail`. Dropping an unfinished handle clears
/// its animation and writes a cancellation message. The handle borrows `Console`
/// so other output and prompts cannot interfere with the active display.
/// Redirected output, tests, `NO_COLOR`, and `--no-interaction` use plain start
/// and finish messages, without per-tick output.
///
/// ```no_run
/// # async fn example(console: &mut laravel::console::Console) -> laravel::Result<()> {
/// let mut progress = console.progress(3, "Importing records...")?;
/// for _ in 0..3 {
///     // Import a record here.
///     progress.advance(1);
/// }
/// progress.finish("Imported three records.")?;
/// # Ok(()) }
/// ```
#[must_use = "keep the progress handle alive until the operation completes"]
pub struct Progress<'a> {
    console: &'a mut Console,
    display: Option<cliclack::ProgressBar>,
    message: String,
    length: Option<u64>,
    position: u64,
    finished: bool,
}

impl std::fmt::Debug for Progress<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Progress")
            .field("message", &self.message)
            .field("length", &self.length)
            .field("position", &self.position)
            .field("finished", &self.finished)
            .finish_non_exhaustive()
    }
}

impl Console {
    /// Wait for Ctrl+C or, on Unix, SIGTERM, using the server's signal handling.
    /// Captured tests never install signal handlers and this future stays pending.
    /// Create the future before borrowing the console for progress. Use it around
    /// asynchronous work, after prompts have completed.
    /// For graceful shutdown callbacks, use [`Command::trap`](super::Command::trap).
    ///
    /// ```no_run
    /// # async fn example(console: &mut laravel::console::Console) -> laravel::Result<()> {
    /// let shutdown = console.shutdown();
    /// let spinner = console.spinner("Working...")?;
    /// tokio::select! {
    ///     () = shutdown => {
    ///         spinner.cancel("Cancelled.")?;
    ///         return Err(laravel::console::PromptError::Cancelled.into());
    ///     }
    ///     () = async { /* Work here. */ } => spinner.finish("Done.")?,
    /// }
    /// # Ok(()) }
    /// ```
    pub fn shutdown(&self) -> impl Future<Output = ()> + Send + 'static {
        let captured = self.is_captured();
        async move {
            if captured {
                std::future::pending().await
            } else {
                crate::foundation::shutdown_signal().await;
            }
        }
    }

    /// Start a spinner for work whose length is unknown.
    ///
    /// ```no_run
    /// # async fn example(console: &mut laravel::console::Console) -> laravel::Result<()> {
    /// let spinner = console.spinner("Connecting...")?;
    /// // Connect to the service here.
    /// spinner.finish("Connected.")?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    /// Fails when the initial plain message cannot be written.
    pub fn spinner(&mut self, message: impl Into<String>) -> io::Result<Progress<'_>> {
        Progress::new(self, None, message.into())
    }

    /// Start a progress bar with a known total. See [`Progress`] for an example.
    ///
    /// # Errors
    /// Fails when the initial plain message cannot be written.
    pub fn progress(&mut self, total: u64, message: impl Into<String>) -> io::Result<Progress<'_>> {
        Progress::new(self, Some(total), message.into())
    }
}

impl<'a> Progress<'a> {
    fn new(console: &'a mut Console, length: Option<u64>, message: String) -> io::Result<Self> {
        let display = if console.is_interactive() && color_allowed() {
            let display = match length {
                Some(total) => cliclack::progress_bar(total),
                None => cliclack::spinner(),
            };
            display.start(&message);
            Some(display)
        } else {
            console.write(&message, true)?;
            None
        };
        Ok(Self {
            console,
            display,
            message,
            length,
            position: 0,
            finished: false,
        })
    }

    /// Advance the bar, saturating at its total. Spinners have no numeric progress.
    pub fn advance(&mut self, amount: u64) {
        if let Some(length) = self.length {
            self.position = self.position.saturating_add(amount).min(length);
            if let Some(display) = &self.display {
                display.set_position(self.position);
            }
        }
    }

    /// Update the active message. Plain output still writes only start and finish.
    pub fn set_message(&mut self, message: impl Into<String>) {
        self.message = message.into();
        if let Some(display) = &self.display {
            display.set_message(&self.message);
        }
    }

    /// The current completed count, or zero for a spinner.
    pub fn position(&self) -> u64 {
        self.position
    }

    /// The total count, or `None` for a spinner.
    pub fn length(&self) -> Option<u64> {
        self.length
    }

    /// Finish successfully and display a final message.
    ///
    /// # Errors
    /// Fails when the final plain message cannot be written.
    pub fn finish(mut self, message: impl AsRef<str>) -> io::Result<()> {
        self.end(message.as_ref(), End::Success)
    }

    /// Finish with a cancellation message. This does not change the command's exit status.
    ///
    /// # Errors
    /// Fails when the final plain message cannot be written.
    pub fn cancel(mut self, message: impl AsRef<str>) -> io::Result<()> {
        self.end(message.as_ref(), End::Cancelled)
    }

    /// Finish with an error message. Return an error or status from the handler separately.
    ///
    /// # Errors
    /// Fails when the final plain message cannot be written.
    pub fn fail(mut self, message: impl AsRef<str>) -> io::Result<()> {
        self.end(message.as_ref(), End::Failed)
    }

    fn end(&mut self, message: &str, end: End) -> io::Result<()> {
        self.finished = true;
        if let Some(display) = &self.display {
            match end {
                End::Success => display.stop(message),
                End::Cancelled => display.cancel(message),
                End::Failed => display.error(message),
            }
            Ok(())
        } else {
            self.console.write(message, true)
        }
    }
}

impl Drop for Progress<'_> {
    fn drop(&mut self) {
        if !self.finished {
            let message = format!("Cancelled: {}", self.message);
            let _ = self.end(&message, End::Cancelled);
        }
    }
}

#[derive(Clone, Copy)]
enum End {
    Success,
    Cancelled,
    Failed,
}
