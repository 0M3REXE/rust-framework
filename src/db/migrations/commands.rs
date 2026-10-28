use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;

use comfy_table::Cell;

use super::database::drop_all_tables;
#[cfg(any(feature = "database-postgres", feature = "database-mysql"))]
use super::missing_database::MissingDatabase;
use super::{Migrations, Migrator};
use crate::Result;
use crate::console::{Commands, Console, clap};
use crate::container::Inject;
use crate::db::DatabaseManager;
use crate::str::Str;

pub(crate) fn register(commands: &mut Commands) {
    commands.add::<Make>().add::<Migrate>().add::<Fresh>().add::<Status>();
}

/// Create an empty migration in `database/migrations`.
#[derive(clap::Parser)]
#[command(name = "make:migration")]
struct Make {
    /// What the migration does, such as `create_posts_table`.
    name: String,
}

#[crate::console::command]
impl Make {
    async fn handle(self, console: &mut Console) -> Result<()> {
        let name = self.name.snake();
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err(crate::Error::msg(
                500,
                format!(
                    "migration name `{}` can only have letters, digits and underscores",
                    self.name
                ),
            ));
        }

        let path = format!(
            "database/migrations/{}_{name}.rs",
            crate::now().strftime("%Y_%m_%d_%H%M%S")
        );
        let file = crate::config().app.base_path.join(&path);
        let write = || {
            fs::create_dir_all(file.parent().expect("the path has a directory"))?;
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&file)?
                .write_all(MIGRATION.as_bytes())
        };
        write().map_err(|error| anyhow::Error::new(error).context(format!("failed to write `{path}`")))?;
        console.success(format!("Migration created `{path}`."));
        Ok(())
    }
}

const MIGRATION: &str = "use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    Ok(())
}
";

/// Run the pending migrations.
#[derive(clap::Parser)]
#[command(name = "migrate")]
struct Migrate {
    /// The database connection to use.
    #[arg(long)]
    database: Option<String>,
    /// Run without asking for confirmation in production.
    #[arg(long)]
    force: bool,
}

#[crate::console::command]
impl Migrate {
    async fn handle(
        self,
        manager: Inject<DatabaseManager>,
        migrations: Inject<Migrations>,
        console: &mut Console,
    ) -> Result<u8> {
        if !confirmed(self.force, console).await? {
            return Ok(1);
        }

        let migrator = migrator(&manager, self.database.as_deref(), &migrations)?;
        on_database(&manager, self.database, async {
            create_missing_database(&manager, &migrator, self.force, console).await?;
            migrate(&migrator, console).await
        })
        .await?;
        Ok(0)
    }
}

/// Drop every table, then run every migration.
#[derive(clap::Parser)]
#[command(name = "migrate:fresh")]
struct Fresh {
    /// The database connection to use.
    #[arg(long)]
    database: Option<String>,
    /// Run without asking for confirmation in production.
    #[arg(long)]
    force: bool,
}

#[crate::console::command]
impl Fresh {
    async fn handle(
        self,
        manager: Inject<DatabaseManager>,
        migrations: Inject<Migrations>,
        console: &mut Console,
    ) -> Result<u8> {
        if !confirmed(self.force, console).await? {
            return Ok(1);
        }

        let migrator = migrator(&manager, self.database.as_deref(), &migrations)?;
        on_database(&manager, self.database, async {
            create_missing_database(&manager, &migrator, self.force, console).await?;
            fresh(&migrator, console).await
        })
        .await?;
        Ok(0)
    }
}

/// List the migrations and whether each has run.
#[derive(clap::Parser)]
#[command(name = "migrate:status")]
struct Status {
    /// The database connection to use.
    #[arg(long)]
    database: Option<String>,
}

#[crate::console::command]
impl Status {
    async fn handle(
        self,
        manager: Inject<DatabaseManager>,
        migrations: Inject<Migrations>,
        console: &mut Console,
    ) -> Result<()> {
        let migrator = migrator(&manager, self.database.as_deref(), &migrations)?;
        let ran = migrator.ran().await?;
        let latest = ran.iter().map(|ran| ran.name.as_str()).max();

        let mut rows: BTreeMap<&str, String> = migrations
            .by_name()
            .into_keys()
            .map(|name| {
                let status = if latest.is_some_and(|latest| latest > name) {
                    "Pending, out of order"
                } else {
                    "Pending"
                };
                (name, status.to_owned())
            })
            .collect();
        for ran in &ran {
            let status = match rows.contains_key(ran.name.as_str()) {
                true => ran.batch.to_string(),
                false => format!("{}, not registered", ran.batch),
            };
            rows.insert(&ran.name, status);
        }

        if rows.is_empty() {
            console.info("No migrations found.");
            return Ok(());
        }
        console.listing(
            vec!["Migration", "Batch"],
            rows.into_iter()
                .map(|(name, status)| vec![Cell::new(name), Cell::new(status)]),
        );
        Ok(())
    }
}

/// Offer to create the connection's database when it doesn't exist, as on a new machine. `--force`
/// creates it without asking, and `--no-interaction` without `--force` leaves it missing.
#[cfg(any(feature = "database-postgres", feature = "database-mysql"))]
async fn create_missing_database(
    manager: &DatabaseManager,
    migrator: &Migrator<'_>,
    force: bool,
    console: &mut Console,
) -> Result<()> {
    let error = match migrator.table_exists().await {
        Ok(_) => return Ok(()),
        Err(error) => error,
    };
    let Some(missing) = MissingDatabase::from_error(&migrator.connection, &error)? else {
        return Err(error);
    };
    if !force {
        if console.no_interaction {
            return Err(error);
        }
        console.warn(format!(
            "The database `{}` doesn't exist on the `{}` connection.",
            missing.name,
            migrator.connection.name()
        ));
        if !console.confirm("Would you like to create it?").default(true).await? {
            return Err(crate::Error::msg(
                500,
                format!("database `{}` wasn't created", missing.name),
            ));
        }
    }

    let name = missing.name.clone();
    missing.create(manager).await?;
    console.success(format!("Database created `{name}`."));
    Ok(())
}

/// Only PostgreSQL and MySQL report a missing database. SQLite creates its file with `mode=rwc`.
#[cfg(not(any(feature = "database-postgres", feature = "database-mysql")))]
#[expect(clippy::unused_async, reason = "it matches the PostgreSQL and MySQL version")]
async fn create_missing_database(_: &DatabaseManager, _: &Migrator<'_>, _: bool, _: &mut Console) -> Result<()> {
    Ok(())
}

async fn migrate(migrator: &Migrator<'_>, console: &mut Console) -> Result<()> {
    let lock = lock(migrator, console).await?;
    let migrated = run_pending(migrator, console).await;
    lock.release().await;
    migrated
}

async fn fresh(migrator: &Migrator<'_>, console: &mut Console) -> Result<()> {
    let lock = lock(migrator, console).await?;
    console.step("Dropping all tables...");
    let fresh = async {
        drop_all_tables(&migrator.connection).await?;
        run_pending(migrator, console).await
    };
    let fresh = fresh.await;
    lock.release().await;
    fresh
}

/// Take the migration lock, so concurrent runs on the database take turns.
async fn lock(migrator: &Migrator<'_>, console: &mut Console) -> Result<super::Lock> {
    migrator
        .lock(|| console.step("Waiting for another `migrate` to finish..."))
        .await
}

/// Run the pending migrations. The caller holds the lock, so this reads the `migrations` table after
/// any concurrent run has finished.
async fn run_pending(migrator: &Migrator<'_>, console: &mut Console) -> Result<()> {
    migrator.create_table().await?;
    let ran = migrator.ran().await?;
    let pending = migrator.pending(&ran);
    if pending.is_empty() {
        console.info("Nothing to migrate.");
        return Ok(());
    }

    let batch = ran.iter().map(|ran| ran.batch).max().unwrap_or(0) + 1;
    for migration in &pending {
        console.step(format!("Migrating `{}`...", migration.name));
        migrator.run(migration, batch).await?;
    }
    console.success(format!("Ran {}.", count(pending.len())));
    Ok(())
}

fn migrator<'m>(manager: &DatabaseManager, database: Option<&str>, migrations: &'m Migrations) -> Result<Migrator<'m>> {
    let connection = match database {
        Some(name) => manager.connection(name)?,
        None => manager.default_connection()?,
    };
    Ok(Migrator::new(connection, migrations))
}

/// Make `--database` the default connection while migrations run, so a connection-free
/// `db::query!` in a migration uses it too.
async fn on_database<F: Future>(manager: &DatabaseManager, database: Option<String>, future: F) -> F::Output {
    match database {
        Some(name) => manager.using_connection(name, future).await,
        None => future.await,
    }
}

async fn confirmed(force: bool, console: &mut Console) -> Result<bool> {
    if force || !crate::config().app.env.is_production() {
        return Ok(true);
    }

    console.warn("The application is in production.");
    let confirmed = console
        .confirm("Are you sure you want to run this command?")
        .default(false)
        .await?;
    if !confirmed {
        console.info("Command cancelled.");
    }
    Ok(confirmed)
}

fn count(migrations: usize) -> String {
    match migrations {
        1 => "1 migration".to_owned(),
        count => format!("{count} migrations"),
    }
}
