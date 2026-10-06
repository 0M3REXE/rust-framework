use std::process::ExitCode;

use laravel::console::{Console, clap};
use laravel::container::Inject;
use laravel::{Application, config::Env};

struct Greetings;

impl Greetings {
    fn greet(&self, name: &str) -> String {
        format!("Hello, {name}!")
    }
}

/// Greet someone by name.
#[derive(clap::Parser)]
#[command(name = "greet")]
struct Greet {
    /// The person to greet.
    name: String,

    /// Print the greeting in uppercase.
    #[arg(long)]
    upper: bool,
}

#[laravel::console::command]
impl Greet {
    async fn handle(self, console: &mut Console, greetings: Inject<Greetings>) -> laravel::Result<()> {
        let message = greetings.greet(&self.name);
        console.info(if self.upper { message.to_uppercase() } else { message })?;
        Ok(())
    }
}

/// Build a greeting interactively.
#[derive(clap::Parser)]
#[command(name = "greet:interactive")]
struct InteractiveGreet;

#[laravel::console::command]
impl InteractiveGreet {
    async fn handle(self, console: &mut Console, greetings: Inject<Greetings>) -> laravel::Result<()> {
        let name = console.ask("What is your name?").default("Taylor").await?;
        let style = console
            .choice("Which style?", ["Normal", "Uppercase"])
            .default("Normal")
            .await?;
        if console.confirm("Display the greeting?").default(true).await? {
            let message = greetings.greet(&name);
            console.info(if style == "Uppercase" {
                message.to_uppercase()
            } else {
                message
            })?;
        }
        Ok(())
    }
}

fn main() -> ExitCode {
    let app = Application::configure()
        .with_env(Env::default())
        .with_services(|services| {
            services.instance(Greetings);
        })
        .with_commands(|commands, _| {
            commands.add::<Greet>();
            commands.add::<InteractiveGreet>();
        })
        .try_create();

    match app {
        Ok(app) => app.run(),
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
