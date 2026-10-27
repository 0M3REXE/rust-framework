use std::collections::BTreeMap;
use std::num::NonZeroUsize;

use comfy_table::Cell;

use super::database::drop_all_tables;
#[cfg(any(feature = "database-postgres", feature = "database-mysql"))]
use super::missing_database::MissingDatabase;
use super::{Migrations, Migrator, Ran};
use crate::Result;
use crate::console::{Commands, Console, clap};
use crate::container::Inject;
use crate::db::DatabaseManager;

pub(crate) fn register(commands: &mut Commands) {
    commands
        .add::<Migrate>()
        .add::<Rollback>()
        .add::<Reset>()
        .add::<Refresh>()
        .add::<Fresh>()
        .add::<Status>();
}

/// Run the pending migrations.
#[derive(clap::Parser)]
#[command(name = "migrate")]
struct Migrate {
    /// The database connection to use.
    #[arg(long)]
    database: Option<String>,
    /// Give each migration its own batch, so they roll back one at a time.
    #[arg(long)]
    step: bool,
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
            migrate(&migrator, self.step, console).await
        })
        .await?;
        Ok(0)
    }
}

/// Roll back the latest batch of migrations.
#[derive(clap::Parser)]
#[command(name = "migrate:rollback")]
struct Rollback {
    /// The database connection to use.
    #[arg(long)]
    database: Option<String>,
    /// Roll back this many migrations instead of the latest batch.
    #[arg(long, conflicts_with = "batch")]
    step: Option<NonZeroUsize>,
    /// Roll back this batch instead of the latest one.
    #[arg(long)]
    batch: Option<i64>,
    /// Run without asking for confirmation in production.
    #[arg(long)]
    force: bool,
}

#[crate::console::command]
impl Rollback {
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
            let mut ran = migrator.ran().await?;
            ran.reverse();
            let latest = ran.first().map(|ran| ran.batch);
            let ran: Vec<Ran> = match (self.step, self.batch) {
                (Some(step), _) => ran.into_iter().take(step.get()).collect(),
                (None, Some(batch)) => ran.into_iter().filter(|ran| ran.batch == batch).collect(),
                (None, None) => ran.into_iter().filter(|ran| Some(ran.batch) == latest).collect(),
            };
            roll_back(&migrator, ran, console).await
        })
        .await?;
        Ok(0)
    }
}

/// Roll back every migration.
#[derive(clap::Parser)]
#[command(name = "migrate:reset")]
struct Reset {
    /// The database connection to use.
    #[arg(long)]
    database: Option<String>,
    /// Run without asking for confirmation in production.
    #[arg(long)]
    force: bool,
}

#[crate::console::command]
impl Reset {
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
        on_database(&manager, self.database, reset(&migrator, console)).await?;
        Ok(0)
    }
}

/// Roll back every migration, then run them all again.
#[derive(clap::Parser)]
#[command(name = "migrate:refresh")]
struct Refresh {
    /// The database connection to use.
    #[arg(long)]
    database: Option<String>,
    /// Run without asking for confirmation in production.
    #[arg(long)]
    force: bool,
}

#[crate::console::command]
impl Refresh {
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
            reset(&migrator, console).await?;
            migrate(&migrator, false, console).await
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
    /// Give each migration its own batch, so they roll back one at a time.
    #[arg(long)]
    step: bool,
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
            console.step("Dropping all tables...");
            drop_all_tables(&migrator.connection).await?;
            migrate(&migrator, self.step, console).await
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

async fn migrate(migrator: &Migrator<'_>, step: bool, console: &mut Console) -> Result<()> {
    migrator.create_table().await?;
    let ran = migrator.ran().await?;
    let pending = migrator.pending(&ran);
    if pending.is_empty() {
        console.info("Nothing to migrate.");
        return Ok(());
    }

    let mut batch = ran.iter().map(|ran| ran.batch).max().unwrap_or(0) + 1;
    for migration in &pending {
        console.step(format!("Migrating `{}`...", migration.name));
        migrator.up(migration, batch).await?;
        if step {
            batch += 1;
        }
    }
    console.success(format!("Ran {}.", count(pending.len())));
    Ok(())
}

async fn reset(migrator: &Migrator<'_>, console: &mut Console) -> Result<()> {
    let mut ran = migrator.ran().await?;
    ran.reverse();
    roll_back(migrator, ran, console).await
}

async fn roll_back(migrator: &Migrator<'_>, ran: Vec<Ran>, console: &mut Console) -> Result<()> {
    let migrations = migrator.reversible(ran)?;
    if migrations.is_empty() {
        console.info("Nothing to roll back.");
        return Ok(());
    }

    for &(name, down) in &migrations {
        console.step(format!("Rolling back `{name}`..."));
        migrator.down(name, down).await?;
    }
    console.success(format!("Rolled back {}.", count(migrations.len())));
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
