//! Typed console commands, registered with the application or a service provider.
//!
//! ```
//! use laravel::console::{Console, clap};
//! use laravel::container::Inject;
//!
//! struct Greetings;
//!
//! /// Greet someone by name.
//! #[derive(clap::Parser)]
//! #[command(name = "greet")]
//! struct Greet {
//!     /// The person to greet.
//!     name: String,
//! }
//!
//! #[laravel::console::command]
//! impl Greet {
//!     async fn handle(self, console: &mut Console, _greetings: Inject<Greetings>) -> laravel::Result<()> {
//!         console.info(format!("Hello, {}!", self.name))?;
//!         Ok(())
//!     }
//! }
//!
//! let app = laravel::Application::configure()
//!     .with_env(laravel::config::Env::default())
//!     .with_services(|services| { services.instance(Greetings); })
//!     .with_commands(|commands, _| { commands.add::<Greet>(); })
//!     .create();
//!
//! laravel::testing::__run(async {
//!     use laravel::testing::MakesConsoleRequests;
//!     app.command("greet Taylor").await.assert_successful().assert_output_contains("Hello, Taylor!");
//! });
//! ```

use std::collections::HashMap;
use std::ffi::OsString;
use std::panic::AssertUnwindSafe;

use futures_util::future::BoxFuture;
use indexmap::IndexMap;

use crate::Application;
use crate::container::{self, Inject};
use crate::context::Context;
use crate::error::Result;

mod output;
mod progress;
mod prompt;
pub(crate) mod signals;

pub use output::Console;
pub use progress::Progress;
pub(crate) use prompt::{Answer, ExpectedKind, ExpectedPrompt};
pub use prompt::{Prompt, PromptError, Suggest};
pub use signals::{Signal, Signals};

/// Argument definitions and derives, re-exported so commands need no direct clap dependency.
pub use clap;

/// Implement [`Command`] from an inherent async `handle` method.
///
/// The method consumes `self` and may take one `&mut Console` and any number
/// of `Inject<T>` service arguments, in any order. Services resolve after the
/// application boots. Return `()`, `u8`, `laravel::Result<()>` or
/// `laravel::Result<u8>`.
///
/// See the [module example](self). Generic impls and generic methods are not supported.
///
/// ```compile_fail
/// use laravel::console::clap;
/// #[derive(clap::Parser)]
/// struct Invalid;
/// #[laravel::console::command]
/// impl Invalid {
///     async fn handle(&self) {}
/// }
/// ```
///
/// ```compile_fail
/// use laravel::console::clap;
/// #[derive(clap::Parser)]
/// struct Invalid;
/// #[laravel::console::command]
/// impl Invalid {
///     async fn handle(self, request: laravel::Request) {}
/// }
/// ```
pub use laravel_omega_macros::command;

/// A typed command. Usually implemented by [`macro@command`].
///
/// Its clap definition supplies the name, description, arguments and options.
/// Every invocation boots the application and receives a fresh application context.
pub trait Command: clap::Parser + Send + 'static {
    /// Register a synchronous callback for one or more signals during this invocation.
    ///
    /// Import `Command` to use `self.trap`. Callbacks run on the command's task,
    /// in its application context, whenever it yields. Keep callbacks short:
    /// request a stop here, then await cleanup in the handler. Registrations end
    /// when the handler returns, fails, panics or is cancelled. No guard is needed.
    ///
    /// ```no_run
    /// use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
    /// use laravel::console::{Command, Signal, clap};
    ///
    /// #[derive(clap::Parser)]
    /// #[command(name = "work")]
    /// struct Work;
    ///
    /// #[laravel::console::command]
    /// impl Work {
    ///     async fn handle(self) -> laravel::Result<()> {
    ///         let stopping = Arc::new(AtomicBool::new(false));
    ///         let stop = Arc::clone(&stopping);
    ///         self.trap(Signal::Interrupt, move |_| stop.store(true, Ordering::Relaxed))?;
    ///         while !stopping.load(Ordering::Relaxed) {
    ///             // Finish each item before checking whether to stop.
    ///             tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    ///         }
    ///         Ok(())
    ///     }
    /// }
    /// ```
    ///
    /// Multiple traps are additive. Each matching callback receives the signal in
    /// registration order. A signal does not automatically stop the handler or
    /// change its exit status. OS notifications can coalesce. Captured tests only
    /// deliver signals supplied by [`TestCommand::sends_signal`](crate::testing::TestCommand::sends_signal).
    ///
    /// # Errors
    ///
    /// Fails for an empty signal selection, an unsupported or uncatchable signal,
    /// an OS registration failure, or an invocation that has already finished.
    ///
    /// # Panics
    ///
    /// Panics outside a command invocation. Callback panics are handled like
    /// command panics: reported failures with exit status `1`.
    #[track_caller]
    fn trap(&self, signals: impl Into<Signals>, callback: impl FnMut(Signal) + Send + 'static) -> std::io::Result<()> {
        let context = Context::expect("Command::trap()");
        let Some(callbacks) = context.command_signals() else {
            panic!("`Command::trap()` can only be used inside a command invocation");
        };
        callbacks.register(signals.into(), callback)
    }

    /// Execute the command, returning a numeric exit status.
    ///
    /// # Errors
    ///
    /// A failure is reported through the application's exception handler and
    /// printed to stderr, with exit status `1`.
    fn handle(self, app: &Application, console: &mut Console) -> impl Future<Output = Result<u8>> + Send;
}

/// The current application's complete console definition, including every command.
///
/// Returns an owned metadata copy: changing it does not change registered commands.
/// Global options and help are built, and CLI invocations retain their executable name.
/// In HTTP handlers and application scopes, the executable name defaults to `app`.
///
/// ```
/// # let app = laravel::Application::configure().with_env(laravel::config::Env::default()).create();
/// # laravel::testing::__run(app.scope(async {
/// let definition = laravel::console::commands();
/// assert!(definition.find_subcommand("route:list").is_some());
/// # }));
/// ```
///
/// # Panics
///
/// Panics outside the application, like other application context helpers.
#[track_caller]
pub fn commands() -> clap::Command {
    Context::expect("laravel::console::commands()").console_definition()
}

/// What a command's inherent `handle` method may return.
///
/// Nothing, or `Ok(())`, means success. A `u8` supplies an explicit status.
/// Only Laravel Omega's `Result` is supported, so `?` converts foreign errors
/// into the application's error type.
pub trait CommandResult: sealed::Result {
    /// Normalize a handler's return value into a numeric exit status.
    #[doc(hidden)]
    fn into_result(self) -> Result<u8>;
}

impl CommandResult for () {
    fn into_result(self) -> Result<u8> {
        Ok(0)
    }
}

impl CommandResult for u8 {
    fn into_result(self) -> Result<u8> {
        Ok(self)
    }
}

impl CommandResult for Result<()> {
    fn into_result(self) -> Result<u8> {
        self.map(|()| 0)
    }
}

impl CommandResult for Result<u8> {
    fn into_result(self) -> Result<u8> {
        self
    }
}

#[doc(hidden)]
pub trait __Dependency: sealed::Dependency + Sized {
    fn resolve() -> Result<Self>;
}

impl<T: Send + Sync + 'static> __Dependency for Inject<T> {
    fn resolve() -> Result<Self> {
        let context = Context::expect("console command injection");
        context
            .services()
            .and_then(container::inject)
            .ok_or_else(|| container::boot_error(container::missing::<T>()))
    }
}

mod sealed {
    pub trait Result {}
    impl Result for () {}
    impl Result for u8 {}
    impl Result for crate::Result<()> {}
    impl Result for crate::Result<u8> {}

    pub trait Dependency {}
    impl<T: Send + Sync + 'static> Dependency for crate::container::Inject<T> {}
}

type Run = for<'a> fn(clap::ArgMatches, &'a Application, &'a mut Console) -> BoxFuture<'a, Result<u8>>;

struct Registered {
    definition: clap::Command,
    run: Run,
}

/// Commands registered by providers and the application.
///
/// Registration runs after configuration is final, before services boot.
/// Registering the same name again replaces its previous definition and handler.
#[derive(Default)]
pub struct Commands(IndexMap<String, Registered>);

impl Commands {
    /// Register a command by type, replacing any command with the same name.
    ///
    /// ```
    /// use laravel::console::{Commands, clap};
    /// #[derive(clap::Parser)]
    /// #[command(name = "inspire")]
    /// struct Inspire;
    /// #[laravel::console::command]
    /// impl Inspire { async fn handle(self) {} }
    /// let mut commands = Commands::default();
    /// commands.add::<Inspire>();
    /// ```
    pub fn add<C: Command>(&mut self) -> &mut Self {
        let definition = C::command();
        self.0.insert(
            definition.get_name().to_owned(),
            Registered {
                definition,
                run: |matches, app, console| {
                    Box::pin(async move {
                        let command = C::from_arg_matches(&matches)?;
                        Command::handle(command, app, console).await
                    })
                },
            },
        );
        self
    }

    pub(crate) fn definition(&self) -> clap::Command {
        clap::Command::new("app")
            .about("The application's console")
            .disable_help_subcommand(true)
            .subcommand_required(true)
            .arg(
                clap::Arg::new("no-interaction")
                    .long("no-interaction")
                    .short('n')
                    .global(true)
                    .help("Use prompt defaults without asking questions")
                    .action(clap::ArgAction::SetTrue),
            )
            .subcommands(self.0.values().map(|command| command.definition.clone()))
    }

    pub(crate) fn validate(&self) -> Result<(), String> {
        let mut names = HashMap::new();
        for command in self.0.values() {
            let owner = command.definition.get_name();
            for name in std::iter::once(owner).chain(command.definition.get_all_aliases()) {
                if let Some(previous) = names.insert(name, owner) {
                    return Err(format!("`{name}` is registered by both `{previous}` and `{owner}`"));
                }
            }
        }
        std::panic::catch_unwind(AssertUnwindSafe(|| self.definition().debug_assert()))
            .map_err(|panic| crate::exceptions::panic::into_error(&*panic).to_string())
    }

    pub(crate) async fn run(
        &self,
        app: &Application,
        program: OsString,
        arguments: Vec<OsString>,
        console: &mut Console,
    ) -> Result<u8> {
        let mut root = self.definition();
        let mut matches = match root.try_get_matches_from_mut(std::iter::once(program).chain(arguments)) {
            Ok(matches) => matches,
            Err(error) => {
                let code = u8::try_from(error.exit_code()).unwrap_or(2);
                if error.use_stderr() {
                    console.error(error.to_string().trim_end())?;
                } else {
                    console.line(error.to_string().trim_end())?;
                }
                return Ok(code);
            }
        };
        if matches.get_flag("no-interaction") {
            console.disable_interaction();
        }
        let (name, matches) = matches.remove_subcommand().expect("a subcommand is required");
        let registered = &self.0[&name];
        root.build();
        let context = Context::expect("console command execution");
        context.set_console_definition(root);
        let (callbacks, signals) = signals::SignalScope::new(console.is_captured(), console.signals.clone());
        context.set_command_signals(callbacks);
        signals.run((registered.run)(matches, app, console)).await?
    }
}

impl std::fmt::Debug for Commands {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.0.keys()).finish()
    }
}
