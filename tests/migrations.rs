use laravel::Application;
use laravel::config::Env;
use laravel::config::database::ConnectionConfig;
use laravel::db::{self, DatabaseManager, Migrations};
use laravel::foundation::StartupError;
use laravel::testing::MakesConsoleRequests;

const USERS: &str = "2026_01_01_000000_create_users_table";
const INDEX: &str = "2026_01_02_000000_index_users_email";
const AUDITS: &str = "2026_01_01_120000_create_audits_table";
const POSTS: &str = "2026_03_01_000000_create_posts_table";

fn reversible() -> Migrations {
    db::migrations!("tests/fixtures/migrations/reversible")
}

fn irreversible() -> Migrations {
    db::migrations!("tests/fixtures/migrations/irreversible")
}

fn failing() -> Migrations {
    db::migrations!("tests/fixtures/migrations/failing")
}

fn failing_connection() -> Migrations {
    db::migrations!("tests/fixtures/migrations/failing-connection")
}

fn memory() -> ConnectionConfig {
    let mut config = ConnectionConfig::new("sqlite::memory:").initialize("PRAGMA foreign_keys = ON");
    config.max_connections = 1;
    config
}

fn application(environment: &str, sets: impl IntoIterator<Item = Migrations>) -> Application {
    sets.into_iter()
        .fold(
            Application::configure()
                .replace_env(Env::from_iter([("APP_ENV", environment)]))
                .with_config(|config, _| {
                    config.database.default = "primary".into();
                    config.database.connections.insert("primary".into(), memory());
                    config.database.connections.insert("reporting".into(), memory());
                }),
            laravel::foundation::ApplicationBuilder::with_migrations,
        )
        .create()
}

/// The `migrations` table's rows, in the order they were written.
async fn recorded(app: &Application, connection: &str) -> laravel::Result<Vec<(String, i64)>> {
    let connection = app.resolve::<DatabaseManager>().await.connection(connection)?;
    let rows = connection
        .query("SELECT migration, batch FROM migrations ORDER BY id")
        .select()
        .await?;
    rows.iter()
        .map(|row| Ok((row.try_get("migration")?, row.try_get("batch")?)))
        .collect()
}

/// The tables and indexes in a SQLite database.
async fn schema(app: &Application, connection: &str) -> laravel::Result<Vec<String>> {
    let connection = app.resolve::<DatabaseManager>().await.connection(connection)?;
    let rows = connection
        .query("SELECT name FROM sqlite_master WHERE name NOT LIKE 'sqlite_%' ORDER BY name")
        .select()
        .await?;
    rows.iter().map(|row| row.try_get("name")).collect()
}

fn ran(rows: &[(&str, i64)]) -> Vec<(String, i64)> {
    rows.iter().map(|(name, batch)| ((*name).to_owned(), *batch)).collect()
}

fn status_line(output: &str, name: &str) -> String {
    output
        .lines()
        .find(|line| line.contains(name))
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .unwrap_or_default()
}

#[tokio::test]
async fn migrate_runs_pending_migrations_in_name_order_as_one_batch() -> laravel::Result<()> {
    let app = application("testing", [reversible()]);

    let migrate = app.command("migrate").await;
    migrate.assert_successful();
    migrate.assert_error_output_contains(&format!("Migrating `{USERS}`..."));
    migrate.assert_error_output_contains("Ran 2 migrations.");
    assert_eq!(recorded(&app, "primary").await?, ran(&[(USERS, 1), (INDEX, 1)]));
    assert_eq!(
        schema(&app, "primary").await?,
        ["migrations", "users", "users_email_index"]
    );

    app.command("migrate")
        .await
        .assert_successful()
        .assert_error_output_contains("Nothing to migrate.");
    assert_eq!(recorded(&app, "primary").await?, ran(&[(USERS, 1), (INDEX, 1)]));

    let status = app.command("migrate:status").await;
    status.assert_successful();
    assert_eq!(status_line(status.output(), USERS), format!("{USERS} 1"));
    assert_eq!(status_line(status.output(), INDEX), format!("{INDEX} 1"));
    Ok(())
}

#[tokio::test]
async fn rollback_undoes_the_latest_batch_or_the_given_steps_and_batch() -> laravel::Result<()> {
    let app = application("testing", [reversible()]);
    app.command("migrate --step").await.assert_successful();
    assert_eq!(recorded(&app, "primary").await?, ran(&[(USERS, 1), (INDEX, 2)]));

    app.command("migrate:rollback")
        .await
        .assert_successful()
        .assert_error_output_contains("Rolled back 1 migration.");
    assert_eq!(recorded(&app, "primary").await?, ran(&[(USERS, 1)]));
    assert_eq!(schema(&app, "primary").await?, ["migrations", "users"]);

    app.command("migrate:rollback --batch 1").await.assert_successful();
    assert_eq!(recorded(&app, "primary").await?, ran(&[]));
    assert_eq!(schema(&app, "primary").await?, ["migrations"]);
    app.command("migrate:rollback")
        .await
        .assert_successful()
        .assert_error_output_contains("Nothing to roll back.");

    app.command("migrate --step").await.assert_successful();
    app.command("migrate:rollback --step 2")
        .await
        .assert_successful()
        .assert_error_output_contains("Rolled back 2 migrations.");
    assert_eq!(recorded(&app, "primary").await?, ran(&[]));
    Ok(())
}

#[tokio::test]
async fn reset_and_refresh_roll_back_every_batch() -> laravel::Result<()> {
    let app = application("testing", [reversible()]);
    app.command("migrate --step").await.assert_successful();

    app.command("migrate:refresh").await.assert_successful();
    assert_eq!(recorded(&app, "primary").await?, ran(&[(USERS, 1), (INDEX, 1)]));

    app.command("migrate:reset").await.assert_successful();
    assert_eq!(recorded(&app, "primary").await?, ran(&[]));
    assert_eq!(schema(&app, "primary").await?, ["migrations"]);
    Ok(())
}

#[tokio::test]
async fn a_failed_migration_keeps_neither_its_changes_nor_its_record() -> laravel::Result<()> {
    let app = application("testing", [reversible(), failing()]);

    let migrate = app.command("migrate").await;
    migrate.assert_failed();
    assert_eq!(
        migrate.error_output().lines().last(),
        Some(
            format!(
                "migration `{POSTS}` failed: database query on `primary` (SQLite): \
                 INSERT INTO missing (id) VALUES (1): error returned from database: \
                 (code: 1) no such table: missing"
            )
            .as_str()
        )
    );
    assert_eq!(recorded(&app, "primary").await?, ran(&[(USERS, 1), (INDEX, 1)]));
    assert!(!schema(&app, "primary").await?.contains(&"posts".to_owned()));

    let status = app.command("migrate:status").await;
    assert_eq!(status_line(status.output(), POSTS), format!("{POSTS} Pending"));
    Ok(())
}

#[tokio::test]
async fn a_failed_migration_without_a_transaction_keeps_its_changes_but_not_its_record() -> laravel::Result<()> {
    let app = application("testing", [failing_connection()]);

    app.command("migrate").await.assert_failed();
    assert_eq!(recorded(&app, "primary").await?, ran(&[]));
    assert_eq!(schema(&app, "primary").await?, ["comments", "migrations"]);
    Ok(())
}

#[tokio::test]
async fn rollback_refuses_a_batch_with_a_missing_down_before_running_any() -> laravel::Result<()> {
    let app = application("testing", [reversible(), irreversible()]);
    app.command("migrate").await.assert_successful();

    for command in ["migrate:rollback", "migrate:reset", "migrate:refresh"] {
        app.command(command)
            .await
            .assert_failed()
            .assert_error_output_contains(&format!(
                "migration `{AUDITS}` has no `down`, so it can't be rolled back"
            ));
    }
    assert_eq!(
        recorded(&app, "primary").await?,
        ran(&[(USERS, 1), (AUDITS, 1), (INDEX, 1)])
    );
    assert_eq!(
        schema(&app, "primary").await?,
        ["audits", "migrations", "users", "users_email_index"]
    );
    Ok(())
}

#[tokio::test]
async fn fresh_drops_every_table_despite_foreign_keys_then_runs_every_migration() -> laravel::Result<()> {
    let app = application("testing", [reversible(), irreversible()]);
    app.command("migrate --step").await.assert_successful();
    let connection = app.resolve::<DatabaseManager>().await.connection("primary")?;
    connection
        .query(
            "CREATE TABLE a_teams (id INTEGER PRIMARY KEY); \
             CREATE TABLE z_members (team_id INTEGER NOT NULL REFERENCES a_teams (id)); \
             INSERT INTO a_teams (id) VALUES (1); \
             INSERT INTO z_members (team_id) VALUES (1);",
        )
        .unprepared()
        .await?;

    let fresh = app.command("migrate:fresh").await;
    fresh.assert_successful();
    fresh.assert_error_output_contains("Dropping all tables...");
    fresh.assert_error_output_contains("Ran 3 migrations.");
    assert_eq!(
        recorded(&app, "primary").await?,
        ran(&[(USERS, 1), (AUDITS, 1), (INDEX, 1)])
    );
    assert_eq!(
        schema(&app, "primary").await?,
        ["audits", "migrations", "users", "users_email_index"]
    );
    let enforced = connection.query("PRAGMA foreign_keys").scalar::<i64>().await?;
    assert_eq!(enforced, Some(1), "fresh should restore foreign key enforcement");
    Ok(())
}

#[tokio::test]
async fn status_flags_unregistered_and_out_of_order_migrations() -> laravel::Result<()> {
    let app = application("testing", [reversible()]);
    app.command("migrate").await.assert_successful();
    let connection = app.resolve::<DatabaseManager>().await.connection("primary")?;
    let removed = "2099_01_01_000000_removed";
    db::query!(connection, "DELETE FROM migrations WHERE migration = {INDEX}")
        .delete()
        .await?;
    db::query!(
        connection,
        "INSERT INTO migrations (migration, batch) VALUES ({removed}, 1)"
    )
    .insert()
    .await?;

    let status = app.command("migrate:status").await;
    status.assert_successful();
    assert_eq!(status_line(status.output(), USERS), format!("{USERS} 1"));
    assert_eq!(
        status_line(status.output(), INDEX),
        format!("{INDEX} Pending, out of order")
    );
    assert_eq!(
        status_line(status.output(), removed),
        format!("{removed} 1, not registered")
    );

    app.command("migrate:rollback")
        .await
        .assert_failed()
        .assert_error_output_contains(&format!(
            "migration `{removed}` isn't registered, so it can't be rolled back"
        ));
    assert_eq!(recorded(&app, "primary").await?, ran(&[(USERS, 1), (removed, 1)]));
    Ok(())
}

#[tokio::test]
async fn status_without_a_migrations_table_lists_every_migration_as_pending() -> laravel::Result<()> {
    let app = application("testing", [reversible()]);

    let status = app.command("migrate:status").await;
    status.assert_successful();
    assert_eq!(status_line(status.output(), USERS), format!("{USERS} Pending"));
    assert_eq!(schema(&app, "primary").await?, Vec::<String>::new());
    Ok(())
}

#[tokio::test]
async fn the_database_option_migrates_another_connection() -> laravel::Result<()> {
    let app = application("testing", [reversible()]);

    app.command("migrate --database reporting").await.assert_successful();
    assert_eq!(recorded(&app, "reporting").await?, ran(&[(USERS, 1), (INDEX, 1)]));
    assert_eq!(schema(&app, "primary").await?, Vec::<String>::new());

    app.command("migrate:rollback --database reporting")
        .await
        .assert_successful();
    assert_eq!(recorded(&app, "reporting").await?, ran(&[]));
    Ok(())
}

#[tokio::test]
async fn production_asks_for_confirmation_unless_forced() -> laravel::Result<()> {
    let app = application("production", [reversible()]);

    app.command("migrate")
        .expects_confirmation("Are you sure you want to run this command?", false)
        .await
        .assert_exit_code(1);
    assert_eq!(schema(&app, "primary").await?, Vec::<String>::new());

    app.command("migrate --force").await.assert_successful();
    assert_eq!(recorded(&app, "primary").await?, ran(&[(USERS, 1), (INDEX, 1)]));
    Ok(())
}

#[test]
fn two_migrations_with_the_same_name_stop_the_application() {
    let error = Application::configure()
        .replace_env(Env::default())
        .with_migrations(reversible())
        .with_migrations(reversible())
        .try_create()
        .expect_err("duplicate migrations should be a startup error");

    assert_eq!(
        error,
        StartupError::Migrations(format!(
            "migrations are registered more than once: `{USERS}`, `{INDEX}`"
        ))
    );
}

#[cfg(feature = "database-postgres")]
#[tokio::test]
#[ignore = "requires OMEGA_TEST_POSTGRES_URL pointing to a disposable database"]
async fn postgres_runs_transaction_steps_atomically_and_connection_steps_outside_transactions() -> laravel::Result<()> {
    let url = std::env::var("OMEGA_TEST_POSTGRES_URL")?;
    let app = Application::configure()
        .replace_env(Env::from_iter([
            ("APP_ENV", "testing"),
            ("DB_CONNECTION", "postgres"),
            ("DATABASE_URL", url.as_str()),
        ]))
        .with_migrations(reversible())
        .with_migrations(failing())
        .create();
    let connection = app.resolve::<DatabaseManager>().await.connection("postgres")?;

    app.command("migrate")
        .await
        .assert_failed()
        .assert_error_output_contains(&format!("migration `{POSTS}` failed: "));
    assert_eq!(recorded(&app, "postgres").await?, ran(&[(USERS, 1), (INDEX, 1)]));
    let tables = connection
        .query("SELECT COUNT(*) FROM information_schema.tables WHERE table_name IN ('users', 'posts')")
        .scalar::<i64>()
        .await?;
    let indexes = connection
        .query("SELECT COUNT(*) FROM pg_indexes WHERE indexname = 'users_email_index'")
        .scalar::<i64>()
        .await?;

    app.command("migrate:reset").await.assert_successful();
    connection.query("DROP TABLE migrations").statement().await?;
    assert_eq!((tables, indexes), (Some(1), Some(1)));
    Ok(())
}

/// A URL for a database that doesn't exist yet, on the same server as `url`.
#[cfg(any(feature = "database-postgres", feature = "database-mysql"))]
fn missing_database(url: &str, prefix: &str) -> (String, String) {
    let name = format!("{prefix}_{}", std::process::id());
    let (server, _) = url.rsplit_once('/').expect("the URL should name a database");
    (format!("{server}/{name}"), name)
}

#[cfg(any(feature = "database-postgres", feature = "database-mysql"))]
fn on_server(connection: &'static str, url: &str) -> Application {
    Application::configure()
        .replace_env(Env::from_iter([
            ("APP_ENV", "testing"),
            ("DB_CONNECTION", connection),
            ("DATABASE_URL", url),
        ]))
        // One physical connection, so a session setting left behind by a command is visible.
        .with_config(move |config, _| {
            if let Some(connection) = config.database.connections.get_mut(connection) {
                connection.max_connections = 1;
            }
        })
        .with_migrations(reversible())
        .create()
}

#[cfg(feature = "database-postgres")]
#[tokio::test]
#[ignore = "requires OMEGA_TEST_POSTGRES_URL pointing to a disposable database"]
async fn postgres_migrate_offers_to_create_a_missing_database_and_fresh_drops_its_tables() -> laravel::Result<()> {
    use laravel::db::sqlx::Postgres;

    let url = std::env::var("OMEGA_TEST_POSTGRES_URL")?;
    let (missing, name) = missing_database(&url, "omega_missing");
    let app = on_server("postgres", &missing);
    let observer = app
        .resolve::<DatabaseManager>()
        .await
        .connect_for::<Postgres>(ConnectionConfig::new(url))?;
    let exists = async || {
        observer
            .query("SELECT COUNT(*) FROM pg_database WHERE datname = $1")
            .bind(name.as_str())
            .scalar::<i64>()
            .await
    };
    observer
        .query(laravel::db::sqlx::AssertSqlSafe(format!(
            "DROP DATABASE IF EXISTS {name} WITH (FORCE)"
        )))
        .statement()
        .await?;

    app.command("migrate -n").await.assert_failed();
    app.command("migrate")
        .expects_confirmation("Would you like to create it?", false)
        .await
        .assert_failed()
        .assert_error_output_contains(&format!("database `{name}` wasn't created"));
    assert_eq!(exists().await?, Some(0));

    app.command("migrate")
        .expects_confirmation("Would you like to create it?", true)
        .await
        .assert_successful()
        .assert_error_output_contains(&format!(
            "The database `{name}` doesn't exist on the `postgres` connection."
        ))
        .assert_error_output_contains(&format!("Database created `{name}`."));
    assert_eq!(exists().await?, Some(1));
    assert_eq!(recorded(&app, "postgres").await?, ran(&[(USERS, 1), (INDEX, 1)]));

    let connection = app.resolve::<DatabaseManager>().await.connection("postgres")?;
    connection
        .query(
            "CREATE TABLE teams (id BIGINT PRIMARY KEY); \
             CREATE TABLE members (team_id BIGINT NOT NULL REFERENCES teams (id)); \
             CREATE VIEW team_ids AS SELECT id FROM teams; \
             INSERT INTO teams (id) VALUES (1); \
             INSERT INTO members (team_id) VALUES (1);",
        )
        .unprepared()
        .await?;
    app.command("migrate:fresh").await.assert_successful();
    let tables = connection
        .query("SELECT string_agg(tablename, ',' ORDER BY tablename) FROM pg_tables WHERE schemaname = 'public'")
        .scalar::<String>()
        .await?;

    connection.close().await;
    observer
        .query(laravel::db::sqlx::AssertSqlSafe(format!(
            "DROP DATABASE {name} WITH (FORCE)"
        )))
        .statement()
        .await?;
    assert_eq!(tables, Some("migrations,users".to_owned()));
    Ok(())
}

#[cfg(feature = "database-mysql")]
#[tokio::test]
#[ignore = "requires OMEGA_TEST_MYSQL_URL pointing to a disposable database"]
async fn mysql_migrate_force_creates_a_missing_database_and_fresh_drops_its_tables() -> laravel::Result<()> {
    use laravel::db::sqlx::MySql;

    let url = std::env::var("OMEGA_TEST_MYSQL_URL")?;
    let (missing, name) = missing_database(&url, "omega_missing");
    let app = on_server("mysql", &missing);
    let observer = app
        .resolve::<DatabaseManager>()
        .await
        .connect_for::<MySql>(ConnectionConfig::new(url))?;
    observer
        .query(laravel::db::sqlx::AssertSqlSafe(format!(
            "DROP DATABASE IF EXISTS `{name}`"
        )))
        .statement()
        .await?;

    app.command("migrate --force")
        .await
        .assert_successful()
        .assert_error_output_contains(&format!("Database created `{name}`."));
    assert_eq!(recorded(&app, "mysql").await?, ran(&[(USERS, 1), (INDEX, 1)]));

    let connection = app.resolve::<DatabaseManager>().await.connection("mysql")?;
    connection
        .query("CREATE TABLE a_teams (id BIGINT PRIMARY KEY) ENGINE = InnoDB")
        .statement()
        .await?;
    connection
        .query("CREATE TABLE z_members (team_id BIGINT NOT NULL, FOREIGN KEY (team_id) REFERENCES a_teams (id)) ENGINE = InnoDB")
        .statement()
        .await?;
    connection.query("INSERT INTO a_teams (id) VALUES (1)").insert().await?;
    connection
        .query("INSERT INTO z_members (team_id) VALUES (1)")
        .insert()
        .await?;
    app.command("migrate:fresh").await.assert_successful();
    let tables = connection
        .query(
            "SELECT GROUP_CONCAT(table_name ORDER BY table_name) FROM information_schema.tables \
             WHERE table_schema = DATABASE()",
        )
        .scalar::<String>()
        .await?;
    let checks = connection.query("SELECT @@FOREIGN_KEY_CHECKS").scalar::<i64>().await?;

    connection.close().await;
    observer
        .query(laravel::db::sqlx::AssertSqlSafe(format!("DROP DATABASE `{name}`")))
        .statement()
        .await?;
    assert_eq!(tables, Some("migrations,users".to_owned()));
    assert_eq!(checks, Some(1), "fresh should turn foreign key checks back on");
    Ok(())
}
