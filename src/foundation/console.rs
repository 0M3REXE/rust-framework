//! The application's console: serving, and commands such as `route:list`.

use std::net::SocketAddr;
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;

use super::Application;
use crate::config::dotenv;
use crate::crypt::Encrypter;
use crate::routing::RouteInfo;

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

        let arguments: Vec<String> = std::env::args().skip(1).collect();
        let (command, options) = match arguments.split_first() {
            Some((command, options)) if !command.starts_with('-') => (command.as_str(), options),
            _ => ("serve", arguments.as_slice()),
        };

        match command {
            "serve" => self.run_server(options),
            "key:generate" => key_generate(&self, options),
            "route:list" => {
                println!("{}", route_list(&self, options));
                ExitCode::SUCCESS
            }
            "list" | "help" => {
                println!("{HELP}");
                ExitCode::SUCCESS
            }
            command => {
                eprintln!("Command `{command}` is not defined.\n\n{HELP}");
                ExitCode::FAILURE
            }
        }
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
        self.boot()
            .await
            .map_err(|error| std::io::Error::other(format!("The application failed to boot: {error}")))?;

        let listener = tokio::net::TcpListener::bind(address).await?;
        let address = listener.local_addr()?;
        let grace = self.config().server.shutdown_timeout;
        let shared = Arc::clone(&self.shared);

        println!(
            "\n  {} is running at http://{address}\n\n  Press Ctrl+C to stop the server\n",
            self.config().app.name
        );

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

    fn run_server(self, options: &[String]) -> ExitCode {
        let server = &self.config().server;
        let host = option(options, "host").unwrap_or_else(|| server.host.clone());
        let port = option(options, "port").unwrap_or_else(|| server.port.to_string());

        let runtime = match tokio::runtime::Runtime::new() {
            Ok(runtime) => runtime,
            Err(error) => {
                eprintln!("Failed to start the async runtime: {error}");
                return ExitCode::FAILURE;
            }
        };

        runtime.block_on(async move {
            if let Err(error) = self.boot().await {
                eprintln!("The application failed to boot: {error}");
                return ExitCode::FAILURE;
            }

            match self.serve(format!("{host}:{port}")).await {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => {
                    eprintln!("Failed to serve on {host}:{port}: {error}");
                    ExitCode::FAILURE
                }
            }
        })
    }
}

/// How long connections get to close once their requests are cut off.
const CLOSING: std::time::Duration = std::time::Duration::from_secs(1);

/// Wait to be told to stop: Ctrl+C, or `SIGTERM` where there are signals.
async fn shutdown_signal() {
    let interrupt = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut terminate) => {
                terminate.recv().await;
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

const HELP: &str = "Usage: <command> [options]

Commands:
  serve          Serve the application [--host=127.0.0.1] [--port=8000]
  route:list     List the routes [--json] [--handler=..] [--path=..] [-v]
  key:generate   Set APP_KEY in .env to a new encryption key [--show] [--force]
  list           List the commands";

/// The `.env` file's contents, or the example file's when there's no `.env`
/// yet: a fresh checkout starts from it, as a new PHP Laravel project's
/// Composer scripts copy it.
///
/// Only a missing `.env` falls back. Any other failure, such as a file that
/// isn't UTF-8, is an error: the example would be written over the real
/// file, losing its secrets.
fn read_env_file(path: &Path, example: &Path) -> std::io::Result<String> {
    match std::fs::read_to_string(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Ok(std::fs::read_to_string(example).unwrap_or_default())
        }
        result => result,
    }
}

/// Generate an encryption key and write it to `.env`, like `php artisan key:generate`.
fn key_generate(application: &Application, options: &[String]) -> ExitCode {
    let key = Encrypter::generate_key(application.config().app.cipher);

    if options.iter().any(|option| option == "--show") {
        println!("{key}");
        return ExitCode::SUCCESS;
    }

    let force = options.iter().any(|option| option == "--force");
    let path = Path::new(".env");

    let contents = match read_env_file(path, Path::new(".env.example")) {
        Ok(contents) => contents,
        Err(error) => {
            eprintln!("Failed to read .env: {error}");
            return ExitCode::FAILURE;
        }
    };

    let contents = match with_key(&contents, &key, force) {
        Ok(contents) => contents,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };

    match std::fs::write(path, contents) {
        Ok(()) => {
            println!("Application key set successfully.");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("Failed to write .env: {error}");
            ExitCode::FAILURE
        }
    }
}

/// A `.env` file's contents with `APP_KEY` set to the key, read as the
/// application reads it at startup, so a key written as `export APP_KEY=`
/// or with spaces is found and replaced like any other.
fn with_key(contents: &str, key: &str, force: bool) -> Result<String, String> {
    let vars = dotenv::parse(contents).map_err(|error| format!("Failed to read .env: {error}"))?;

    if dotenv::value(&vars, "APP_KEY").is_some_and(|current| !current.is_empty()) && !force {
        return Err(
            "An application key is already set. Use --force to replace it, which makes existing encrypted data unreadable."
                .to_owned(),
        );
    }

    let line = format!("APP_KEY={key}");
    let contents = contents.strip_prefix('\u{feff}').unwrap_or(contents);
    let contents = if contents.lines().any(|existing| dotenv::assigns(existing, "APP_KEY")) {
        contents
            .lines()
            .map(|existing| {
                if dotenv::assigns(existing, "APP_KEY") {
                    line.as_str()
                } else {
                    existing
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
            + "\n"
    } else {
        format!("{line}\n{contents}")
    };

    // An assignment inside a multi-line value isn't a line of its own, so
    // check that the key is the one the application will read.
    match dotenv::parse(&contents) {
        Ok(vars) if dotenv::value(&vars, "APP_KEY") == Some(key) => Ok(contents),
        _ => Err("Failed to set the key: write `APP_KEY=` on a line of its own in .env, and try again.".to_owned()),
    }
}

/// The value of `--name=value` or `--name value`.
fn option(options: &[String], name: &str) -> Option<String> {
    let flag = format!("--{name}");

    options.iter().enumerate().find_map(|(index, option)| {
        let value = option.strip_prefix(&flag)?;

        match value.strip_prefix('=') {
            Some(value) => Some(value.to_owned()),
            None if value.is_empty() => options.get(index + 1).cloned(),
            None => None,
        }
    })
}

fn route_list(application: &Application, options: &[String]) -> String {
    let handler = option(options, "handler");
    let path = option(options, "path");

    let routes: Vec<&RouteInfo> = application
        .routes()
        .iter()
        .filter(|route| {
            handler
                .as_ref()
                .is_none_or(|handler| route.handler.contains(handler.as_str()))
        })
        .filter(|route| path.as_ref().is_none_or(|path| route.uri.contains(path.as_str())))
        .collect();

    if options.iter().any(|option| option == "--json") {
        return serde_json::to_string_pretty(&routes).unwrap_or_default();
    }

    if routes.is_empty() {
        return "Your application doesn't have any routes matching the given criteria.".to_owned();
    }

    let verbose = options.iter().any(|option| option == "-v");
    let methods: Vec<String> = routes.iter().map(|route| route.methods.join("|")).collect();
    let method_width = methods.iter().map(String::len).max().unwrap_or(0);
    let uri_width = routes.iter().map(|route| route.uri.len()).max().unwrap_or(0);

    let mut lines = vec![String::new()];

    for (route, methods) in routes.iter().zip(methods) {
        lines.push(format!(
            "  {methods:method_width$}  {:uri_width$}  {}",
            route.uri, route.handler
        ));

        if verbose {
            for middleware in &route.middleware {
                lines.push(format!("  {:method_width$}  {:uri_width$}  ⇂ {middleware}", "", ""));
            }
        }
    }

    lines.push(format!("\n  Showing [{}] routes\n", routes.len()));
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn directory(name: &str) -> std::path::PathBuf {
        let directory = std::env::temp_dir().join(format!("laravel-console-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    #[test]
    fn keys_are_set_where_theyre_assigned() {
        let contents = with_key("APP_NAME=Laravel\nAPP_KEY=\nAPP_ENV=local\n", "base64:new", false).unwrap();

        assert_eq!(contents, "APP_NAME=Laravel\nAPP_KEY=base64:new\nAPP_ENV=local\n");
    }

    #[test]
    fn keys_are_added_when_missing() {
        assert_eq!(
            with_key("APP_NAME=Laravel\n", "base64:new", false).unwrap(),
            "APP_KEY=base64:new\nAPP_NAME=Laravel\n"
        );
    }

    #[rstest::rstest]
    #[case::plain("APP_KEY=base64:old\n")]
    #[case::exported("export APP_KEY=base64:old\n")]
    #[case::spaced("  APP_KEY = base64:old\n")]
    #[case::quoted("APP_KEY=\"base64:old\"\n")]
    #[case::after_a_byte_order_mark("\u{feff}APP_KEY=base64:old\n")]
    #[case::after_an_empty_one("APP_KEY=base64:old\nAPP_KEY=\n")]
    fn existing_keys_are_only_replaced_by_force(#[case] contents: &str) {
        assert!(with_key(contents, "base64:new", false).is_err());

        let replaced = with_key(contents, "base64:new", true).unwrap();
        let vars = dotenv::parse(&replaced).unwrap();
        assert_eq!(dotenv::value(&vars, "APP_KEY"), Some("base64:new"));
        assert!(!replaced.contains("old"), "{replaced}");
    }

    #[test]
    fn invalid_env_files_are_left_alone() {
        assert!(with_key("APP NAME=Laravel\n", "base64:new", true).is_err());
    }

    #[test]
    fn a_missing_env_file_starts_from_the_example() {
        let directory = directory("missing");
        std::fs::write(directory.join(".env.example"), "APP_NAME=Laravel\n").unwrap();

        let contents = read_env_file(&directory.join(".env"), &directory.join(".env.example")).unwrap();

        assert_eq!(contents, "APP_NAME=Laravel\n");
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn an_env_file_that_cant_be_read_is_an_error() {
        let directory = directory("unreadable");
        std::fs::write(directory.join(".env"), b"DB_PASSWORD=secret\n# caf\xe9\n").unwrap();
        std::fs::write(directory.join(".env.example"), "APP_KEY=\n").unwrap();

        let result = read_env_file(&directory.join(".env"), &directory.join(".env.example"));

        assert!(result.is_err());
        let _ = std::fs::remove_dir_all(directory);
    }
}
