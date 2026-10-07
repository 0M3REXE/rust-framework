use std::io::{self, IsTerminal, Write};

use comfy_table::{ContentArrangement, Table, presets::UTF8_FULL_CONDENSED};

use super::prompt::{Interaction, Prompt, Question};

/// A command's output and interactive input.
///
/// Informational output uses stdout; warnings, errors and prompts use stderr.
/// Styling is disabled for redirected streams, `NO_COLOR`, and in-process tests.
#[derive(Debug)]
pub struct Console {
    output: Output,
    pub(super) interaction: Interaction,
    pub(super) no_interaction: bool,
    pub(crate) questions: Vec<String>,
    pub(crate) signals: super::signals::ScriptedSignals,
}

#[derive(Debug)]
enum Output {
    Terminal,
    Captured { stdout: Vec<u8>, stderr: Vec<u8> },
}

impl Console {
    /// Whether a real interactive terminal is available for custom terminal UI.
    ///
    /// Returns false for captured tests, `--no-interaction`, or redirected stdin
    /// or stderr. Scripted answers to the built-in prompt helpers still work in
    /// tests even when this returns false.
    ///
    /// ```no_run
    /// # fn example(console: &mut laravel::console::Console) -> std::io::Result<()> {
    /// if console.is_interactive() {
    ///     console.info("Interactive terminal available.")?;
    /// }
    /// # Ok(()) }
    /// ```
    pub fn is_interactive(&self) -> bool {
        !self.is_captured() && !self.no_interaction && io::stdin().is_terminal() && io::stderr().is_terminal()
    }

    pub(crate) fn is_captured(&self) -> bool {
        matches!(self.output, Output::Captured { .. })
    }

    pub(crate) fn terminal() -> Self {
        Self {
            output: Output::Terminal,
            interaction: Interaction::Terminal,
            no_interaction: false,
            questions: Vec::new(),
            signals: super::signals::ScriptedSignals::default(),
        }
    }

    pub(crate) fn captured() -> Self {
        Self {
            output: Output::Captured {
                stdout: Vec::new(),
                stderr: Vec::new(),
            },
            interaction: Interaction::Disabled,
            no_interaction: false,
            questions: Vec::new(),
            signals: super::signals::ScriptedSignals::default(),
        }
    }

    pub(crate) fn disable_interaction(&mut self) {
        self.no_interaction = true;
    }

    pub(crate) fn into_output(self) -> (String, String) {
        match self.output {
            Output::Captured { stdout, stderr } => (
                String::from_utf8_lossy(&stdout).into_owned(),
                String::from_utf8_lossy(&stderr).into_owned(),
            ),
            Output::Terminal => (String::new(), String::new()),
        }
    }

    /// Write a plain line to stdout, without styling.
    ///
    /// # Errors
    /// Fails when the output cannot be written.
    pub fn line(&mut self, message: impl AsRef<str>) -> io::Result<()> {
        self.write(message.as_ref(), false)
    }

    /// Write a green informational line to stdout.
    ///
    /// # Errors
    /// Fails when the output cannot be written.
    pub fn info(&mut self, message: impl AsRef<str>) -> io::Result<()> {
        self.styled(message.as_ref(), &console::Style::new().green(), false)
    }

    /// Write a yellow warning to stderr.
    ///
    /// # Errors
    /// Fails when the output cannot be written.
    pub fn warn(&mut self, message: impl AsRef<str>) -> io::Result<()> {
        self.styled(message.as_ref(), &console::Style::new().yellow(), true)
    }

    /// Write a red error to stderr.
    ///
    /// # Errors
    /// Fails when the output cannot be written.
    pub fn error(&mut self, message: impl AsRef<str>) -> io::Result<()> {
        self.styled(message.as_ref(), &console::Style::new().red(), true)
    }

    fn styled(&mut self, message: &str, style: &console::Style, stderr: bool) -> io::Result<()> {
        let terminal = if stderr {
            io::stderr().is_terminal()
        } else {
            io::stdout().is_terminal()
        };
        let styled = style
            .apply_to(message)
            .force_styling(!self.is_captured() && terminal && color_allowed());
        self.write(&styled.to_string(), stderr)
    }

    pub(super) fn write(&mut self, message: &str, error: bool) -> io::Result<()> {
        match &mut self.output {
            Output::Terminal if error => writeln!(io::stderr().lock(), "{message}"),
            Output::Terminal => writeln!(io::stdout().lock(), "{message}"),
            Output::Captured { stderr, .. } if error => writeln!(stderr, "{message}"),
            Output::Captured { stdout, .. } => writeln!(stdout, "{message}"),
        }
    }

    /// Render a table with headers and rows. Cells support Unicode and newlines.
    ///
    /// Terminal output wraps to the available width. Captured and redirected
    /// output uses the full content width.
    ///
    /// ```no_run
    /// # async fn example(console: &mut laravel::console::Console) -> laravel::Result<()> {
    /// console.table(["Name", "Status"], [["Taylor", "Active"], ["Jess", "Pending"]])?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    /// Fails when a row has a different number of cells than the header, or
    /// when the output cannot be written.
    pub fn table<H, R, C>(&mut self, headers: H, rows: R) -> io::Result<()>
    where
        H: IntoIterator,
        H::Item: AsRef<str>,
        R: IntoIterator<Item = C>,
        C: IntoIterator,
        C::Item: AsRef<str>,
    {
        let headers: Vec<String> = headers.into_iter().map(|cell| cell.as_ref().to_owned()).collect();
        let mut table = Table::new();
        table.load_preset(UTF8_FULL_CONDENSED).set_header(&headers);
        if !self.is_captured() && io::stdout().is_terminal() {
            table
                .set_content_arrangement(ContentArrangement::Dynamic)
                .set_width(console::Term::stdout().size().1);
        }
        for row in rows {
            let cells: Vec<String> = row.into_iter().map(|cell| cell.as_ref().to_owned()).collect();
            if cells.len() != headers.len() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Table rows must have the same number of cells as the header.",
                ));
            }
            table.add_row(cells);
        }
        self.line(table.to_string())
    }

    /// Ask for editable text. Await the prompt, optionally providing a default.
    ///
    /// ```no_run
    /// # async fn example(console: &mut laravel::console::Console) -> laravel::Result<()> {
    /// let name = console.ask("What is your name?").default("Taylor").await?;
    /// console.info(format!("Hello, {name}!"))?;
    /// # Ok(()) }
    /// ```
    pub fn ask(&mut self, question: impl Into<String>) -> Prompt<'_, String> {
        Prompt::text(self, question.into(), Question::Text)
    }

    /// Ask for masked text. Empty input is accepted unless `required(true)` is set.
    /// Password defaults and scripted answers are redacted from debug output.
    ///
    /// ```no_run
    /// # async fn example(console: &mut laravel::console::Console) -> laravel::Result<()> {
    /// let password = console.password("Password?").required(true).await?;
    /// # Ok(()) }
    /// ```
    pub fn password(&mut self, question: impl Into<String>) -> Prompt<'_, String> {
        Prompt::text(self, question.into(), Question::Password)
    }

    /// Display a titled note on stderr. Redirected and captured output is plain text.
    ///
    /// ```no_run
    /// # fn example(console: &mut laravel::console::Console) -> std::io::Result<()> {
    /// console.note("Next steps", "Review your configuration, then run the import.")?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    /// Fails when the note cannot be written.
    pub fn note(&mut self, title: impl AsRef<str>, message: impl AsRef<str>) -> io::Result<()> {
        if !self.is_captured() && io::stderr().is_terminal() && color_allowed() {
            cliclack::note(title.as_ref(), message.as_ref())
        } else {
            self.write(&format!("{}\n{}", title.as_ref(), message.as_ref()), true)
        }
    }

    /// Ask for a yes/no answer. An explicit default is required without interaction.
    ///
    /// ```no_run
    /// # async fn example(console: &mut laravel::console::Console) -> laravel::Result<()> {
    /// if console.confirm("Send the emails?").default(false).await? {
    ///     console.info("Sending...")?;
    /// }
    /// # Ok(()) }
    /// ```
    pub fn confirm(&mut self, question: impl Into<String>) -> Prompt<'_, bool> {
        Prompt::confirmation(self, question.into())
    }

    /// Choose one of the provided values using an arrow-key menu.
    ///
    /// The result and optional default are the value, rather than its index.
    ///
    /// ```no_run
    /// # async fn example(console: &mut laravel::console::Console) -> laravel::Result<()> {
    /// let queue = console.choice("Which queue?", ["default", "high"]).default("default").await?;
    /// # Ok(()) }
    /// ```
    pub fn choice<I, S>(&mut self, question: impl Into<String>, choices: I) -> Prompt<'_, String>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let choices = choices.into_iter().map(|choice| choice.as_ref().to_owned()).collect();
        Prompt::text(self, question.into(), Question::Choice(choices))
    }

    /// Choose multiple values. Space toggles an option; Enter submits.
    /// Empty selections are accepted unless `required(true)` is set.
    /// Values are returned in menu order, including in tests and with defaults.
    ///
    /// ```no_run
    /// # async fn example(console: &mut laravel::console::Console) -> laravel::Result<()> {
    /// let roles = console.multiselect("Roles?", ["admin", "editor"])
    ///     .searchable().default(["editor"]).await?;
    /// # Ok(()) }
    /// ```
    pub fn multiselect<I, S>(&mut self, question: impl Into<String>, choices: I) -> Prompt<'_, Vec<String>>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let choices = choices.into_iter().map(|choice| choice.as_ref().to_owned()).collect();
        Prompt::multiple(self, question.into(), choices)
    }
}

pub(super) fn color_allowed() -> bool {
    std::env::var_os("NO_COLOR").is_none_or(|value| value.is_empty())
        && std::env::var_os("TERM").is_none_or(|value| value != "dumb")
}
