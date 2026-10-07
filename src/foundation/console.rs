//! The application's console: serving, and commands such as `route:list`.

use std::ffi::OsString;
use std::net::SocketAddr;
use std::panic::AssertUnwindSafe;
use std::process::ExitCode;
use std::sync::Arc;

use super::Application;
use crate::config::dotenv;
use crate::console::Console;
use crate::context::Context;
use futures_util::FutureExt;

impl Application {
    /// Run the console command given on the command line, serving the
    /// application by default:
    ///
    /// - `serve [--host=127.0.0.1] [--port=8000]`: serve the application.
    /// - `route:list [--json] [--handler=..] [--path=..] [-v]`: list the routes.
    /// - `key:generate [--show] [--force]`: set `APP_KEY` in `.env`.
    ///
    /// Commands run in the app's own binary, so they see its routes:
    /// `cargo run -- route:list`.
    ///
    /// It loads `.env` into the process's environment first, for libraries
    /// that read it directly, so call it from `main` before starting threads
    /// of your own.
    pub fn run(self) -> ExitCode {
        // As in PHP Laravel, `.env` is in the process's environment, for
        // libraries that read it directly, such as AWS's. The runtime, and the
        // logging thread, haven't started, so nothing reads it while it's set.
        if let Some(contents) = &self.dotenv {
            dotenv::export(contents);
        }

        // Held until the command ends, so buffered lines are written.
        let _logs = self.init_logging().inspect_err(|error| eprintln!("{error}")).ok();

        let mut arguments = std::env::args_os();
        let program = arguments.next().unwrap_or_else(|| OsString::from("app"));
        let arguments: Vec<OsString> = arguments.collect();
        let runtime = match tokio::runtime::Runtime::new() {
            Ok(runtime) => runtime,
            Err(error) => {
                eprintln!("Failed to start the async runtime: {error}");
                return ExitCode::FAILURE;
            }
        };

        let mut console = Console::terminal();
        ExitCode::from(runtime.block_on(self.run_command(program, Ok(arguments), &mut console)))
    }

    pub(crate) async fn run_command(
        &self,
        program: OsString,
        arguments: Result<Vec<OsString>, String>,
        console: &mut Console,
    ) -> u8 {
        Context::new(Arc::clone(&self.shared), None)
            .scope(async {
                let result = AssertUnwindSafe(async {
                    self.boot().await?;
                    match arguments {
                        Ok(mut arguments) => {
                            let input = arguments
                                .iter()
                                .position(|argument| argument != "-n" && argument != "--no-interaction");
                            if input.is_none()
                                || input.is_some_and(|index| {
                                    arguments[index].to_str().is_some_and(|argument| {
                                        argument.starts_with('-') && !matches!(argument, "-h" | "--help")
                                    })
                                })
                            {
                                arguments.insert(input.unwrap_or(arguments.len()), OsString::from("serve"));
                            }
                            self.shared.commands.run(self, program, arguments, console).await
                        }
                        Err(error) => {
                            console.error(error)?;
                            Ok(2)
                        }
                    }
                })
                .catch_unwind()
                .await
                .unwrap_or_else(|panic| Err(crate::exceptions::panic::into_error(&*panic)));

                match result {
                    Ok(code) => code,
                    Err(error) => self.command_failed(&error, console),
                }
            })
            .await
    }

    fn command_failed(&self, error: &crate::Error, console: &mut Console) -> u8 {
        if matches!(
            error.downcast_ref::<crate::console::PromptError>(),
            Some(crate::console::PromptError::Cancelled)
        ) {
            return 130;
        }
        self.shared.exceptions.report(error);
        let _ = console.error(error.to_string());
        1
    }

    /// Boot the application, then serve it until it's told to stop, by
    /// Ctrl+C or, as process managers and containers do, `SIGTERM`.
    ///
    /// Stopping is graceful: the server stops accepting connections, and
    /// requests in progress get up to the `server` section's
    /// `shutdown_timeout` to finish, so a deploy doesn't cut them off.
    /// Requests still running after that are cut off with a `503`, even if
    /// the runtime goes on running other work.
    ///
    /// # Errors
    ///
    /// Fails when the application fails to boot, or the address can't be bound.
    pub async fn serve(self, address: impl tokio::net::ToSocketAddrs) -> std::io::Result<()> {
        self.serve_with_output(address, &mut Console::terminal()).await
    }

    pub(super) async fn serve_with_output(
        self,
        address: impl tokio::net::ToSocketAddrs,
        console: &mut Console,
    ) -> std::io::Result<()> {
        self.boot()
            .await
            .map_err(|error| std::io::Error::other(format!("The application failed to boot: {error}")))?;

        let listener = tokio::net::TcpListener::bind(address).await?;
        let address = listener.local_addr()?;
        let grace = self.config().server.shutdown_timeout;
        let shared = Arc::clone(&self.shared);

        console.info(format!(
            "\n  {} is running at http://{address}\n\n  Press Ctrl+C to stop the server\n",
            self.config().app.name
        ))?;

        let (stopping, stopped) = tokio::sync::oneshot::channel();
        let server = axum::serve(
            listener,
            self.router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(async move {
            shutdown_signal().await;
            shared.shutdown.begin();
            tracing::info!(target: "laravel::server", "Stopping: finishing requests in progress, for up to {grace:?}");
            let _ = stopping.send(());
        });

        // Requests still running once the grace period is over are cut off,
        // rather than holding up the deploy.
        let deadline = async move {
            if stopped.await.is_ok() {
                tokio::time::sleep(grace).await;
            } else {
                std::future::pending::<()>().await;
            }
        };

        let mut server = std::pin::pin!(server.into_future());
        tokio::select! {
            result = server.as_mut() => {
                tracing::info!(target: "laravel::server", "Stopped");
                result
            }
            () = deadline => {
                tracing::warn!(target: "laravel::server", "Stopped with requests still in progress after {grace:?}");

                // Dropping the server leaves connections running in tasks of
                // their own, so the requests are cut off first, then given a
                // moment to send that and close.
                self.shared.shutdown.cut_off();
                let _ = tokio::time::timeout(CLOSING, server).await;
                Ok(())
            }
        }
    }
}

/// How long connections get to close once their requests are cut off.
const CLOSING: std::time::Duration = std::time::Duration::from_secs(1);

/// Wait to be told to stop: Ctrl+C, or `SIGTERM` where there are signals.
pub(crate) async fn shutdown_signal() {
    #[cfg(unix)]
    let interrupt = async {
        if let Ok(interrupt) = crate::console::signals::Listener::new(crate::console::Signal::Interrupt) {
            let _ = interrupt.receive().await;
        }
    };

    #[cfg(not(unix))]
    let interrupt = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        match crate::console::signals::Listener::new(crate::console::Signal::Terminate) {
            Ok(terminate) => {
                let _ = terminate.receive().await;
            }
            Err(_) => std::future::pending().await,
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = interrupt => {}
        () = terminate => {}
    }
}
