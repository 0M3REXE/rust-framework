//! Installing the application's logger, from its `logging` configuration
//! and the layers it was given.

use std::fmt;
use std::io::IsTerminal;
use std::sync::{Mutex, PoisonError};

use tracing_appender::non_blocking::{NonBlocking, WorkerGuard};
use tracing_appender::rolling::{self, Rotation};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{Layer, Registry};

use super::Application;
use crate::config::logging::{Destination, LogChannel, LogFormat, Logging};

/// A `tracing` layer, boxed so layers of different types can be kept together.
type BoxedLayer = Box<dyn Layer<Registry> + Send + Sync>;

/// More places for log events to go, alongside the configured channels:
/// any `tracing` [`Layer`], such as Sentry's.
///
/// ```no_run
/// # fn sentry_layer() -> impl tracing_subscriber::Layer<tracing_subscriber::Registry> + Send + Sync { tracing_subscriber::layer::Identity::new() }
/// use tracing_subscriber::Layer;
/// use tracing_subscriber::filter::LevelFilter;
///
/// laravel::Application::configure().with_logging(|logging, _| {
///     logging.layer(sentry_layer().with_filter(LevelFilter::ERROR));
/// });
/// ```
///
/// Service providers add layers too, so a package can bring its own.
#[derive(Default)]
pub struct LogLayers(Vec<BoxedLayer>);

impl LogLayers {
    /// Send log events to a layer too. Filter the layer itself to choose
    /// which events it gets, such as only errors.
    pub fn layer<L>(&mut self, layer: L) -> &mut Self
    where
        L: Layer<Registry> + Send + Sync + 'static,
    {
        self.0.push(Box::new(layer));
        self
    }
}

impl fmt::Debug for LogLayers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("LogLayers").field(&self.0.len()).finish()
    }
}

/// The layers waiting to be installed: taken by the first install.
#[derive(Debug, Default)]
pub(crate) struct PendingLayers(Mutex<Option<LogLayers>>);

impl PendingLayers {
    pub(crate) fn new(layers: LogLayers) -> Self {
        Self(Mutex::new(Some(layers)))
    }

    fn take(&self) -> LogLayers {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
            .unwrap_or_default()
    }
}

/// Keeps the logger writing: lines are written on background threads, and
/// dropping the guard flushes them. Hold it for as long as the application
/// runs.
#[derive(Debug)]
#[must_use = "logs stop being written when the guard is dropped"]
pub struct LogGuard(#[expect(dead_code, reason = "they flush when dropped")] Vec<WorkerGuard>);

/// Why the logger couldn't be installed.
#[derive(Debug, thiserror::Error)]
pub enum LoggingError {
    /// The `daily` channel's directory can't be written.
    #[error("Log files can't be written in `{path}`: {source}")]
    Files {
        /// The directory.
        path: String,
        /// Why.
        source: rolling::InitError,
    },
    /// The process already has a logger, such as one a test installed.
    #[error("A logger is already installed")]
    AlreadyInstalled,
}

impl Application {
    /// Install the application's logger: every `tracing` event from then
    /// on, the application's and its packages', is written to each of the
    /// configured channels, and sent to the layers added with
    /// [`with_logging`](super::ApplicationBuilder::with_logging).
    /// [`Application::run`] does this for every command.
    ///
    /// # Errors
    ///
    /// Fails when the `daily` channel can't write its directory, or the
    /// process already has a logger.
    pub fn init_logging(&self) -> Result<LogGuard, LoggingError> {
        let config = &self.config().logging;
        let mut layers = Vec::with_capacity(config.channels.len());
        let mut guards = Vec::with_capacity(config.channels.len());

        for channel in &config.channels {
            let (writer, guard, ansi) = self.writer(channel, config)?;
            layers.push(channel_layer(channel, config, writer, ansi));
            guards.push(guard);
        }
        layers.extend(self.log_layers.take().0);

        tracing_subscriber::registry()
            .with(layers)
            .try_init()
            .map_err(|_| LoggingError::AlreadyInstalled)?;

        Ok(LogGuard(guards))
    }

    /// The channel's writer, on a background thread so logging never slows
    /// a request, and whether it's a terminal that shows colors.
    fn writer(&self, channel: &LogChannel, config: &Logging) -> Result<(NonBlocking, WorkerGuard, bool), LoggingError> {
        Ok(match channel.destination {
            Destination::Stderr => {
                let (writer, guard) = tracing_appender::non_blocking(std::io::stderr());
                (writer, guard, std::io::stderr().is_terminal())
            }
            Destination::Stdout => {
                let (writer, guard) = tracing_appender::non_blocking(std::io::stdout());
                (writer, guard, std::io::stdout().is_terminal())
            }
            Destination::Daily => {
                let path = self.config().app.base_path.join(&config.path);
                let files = rolling::Builder::new()
                    .rotation(Rotation::DAILY)
                    .filename_prefix("laravel")
                    .filename_suffix("log")
                    .max_log_files(config.days)
                    .build(&path)
                    .map_err(|source| LoggingError::Files {
                        path: path.display().to_string(),
                        source,
                    })?;

                let (writer, guard) = tracing_appender::non_blocking(files);
                (writer, guard, false)
            }
        })
    }
}

/// A channel's layer: its format, writing to its writer, filtered to its level.
fn channel_layer(channel: &LogChannel, config: &Logging, writer: NonBlocking, ansi: bool) -> BoxedLayer {
    let filter = channel.level.as_ref().unwrap_or(&config.level).filter();
    let layer = tracing_subscriber::fmt::layer().with_writer(writer);

    match channel.format.unwrap_or(config.format) {
        LogFormat::Text => layer.with_ansi(ansi).with_filter(filter).boxed(),
        // Each line carries the request's fields (its ID, method, path and
        // route) once, from the current span, rather than the whole stack.
        LogFormat::Json => layer
            .json()
            .with_current_span(true)
            .with_span_list(false)
            .with_filter(filter)
            .boxed(),
    }
}
