use laravel::Application;
use laravel::config::Env;
use laravel::db::{DatabaseManager, Migrations};
use laravel::foundation::StartupError;

use crate::migrations::{audits, users};
use crate::support::TempDir;

fn application(url: &str, migrations: Migrations) -> Application {
    Application::configure()
        .replace_env(Env::from_iter([
            ("APP_ENV", "testing"),
            ("DB_CONNECTION", "primary"),
            ("DATABASE_URL", url),
        ]))
        .with_migrations(migrations)
        .refresh_database()
        .create()
}

async fn count(app: &Application, sql: &'static str) -> laravel::Result<i64> {
    let connection = app.resolve::<DatabaseManager>().await.default_connection()?;
    Ok(connection.query(sql).scalar::<i64>().await?.unwrap_or(0))
}

#[tokio::test]
async fn each_test_starts_from_the_migrated_database_and_its_changes_roll_back() -> laravel::Result<()> {
    let root = TempDir::new("refresh-file");
    let url = format!("sqlite://{}?mode=rwc", root.join("database.sqlite").display());

    for _ in 0..2 {
        let app = application(&url, users());
        assert_eq!(count(&app, "SELECT COUNT(*) FROM users").await?, 0);
        let connection = app.resolve::<DatabaseManager>().await.default_connection()?;
        connection
            .query("INSERT INTO users (email) VALUES ('taylor@laravel.com')")
            .insert()
            .await?;
        assert_eq!(count(&app, "SELECT COUNT(*) FROM users").await?, 1);
        assert_eq!(count(&app, "SELECT COUNT(*) FROM migrations").await?, 2);
        drop(connection);
        drop(app);
    }
    Ok(())
}

#[tokio::test]
async fn application_transactions_commit_into_the_tests_transaction_and_run_after_commit_callbacks()
-> laravel::Result<()> {
    let root = TempDir::new("refresh-transactions");
    let url = format!("sqlite://{}?mode=rwc", root.join("database.sqlite").display());
    let app = application(&url, users());
    let connection = app.resolve::<DatabaseManager>().await.default_connection()?;
    let committed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));

    let flag = committed.clone();
    app.scope(async || {
        connection
            .transaction(async |tx| {
                assert_eq!(tx.level(), 1);
                tx.query("INSERT INTO users (email) VALUES ('a@laravel.com')")
                    .insert()
                    .await?;
                tx.after_commit(move || async move {
                    flag.store(true, std::sync::atomic::Ordering::SeqCst);
                    Ok(())
                })
                .await
            })
            .await
    })
    .await?;
    assert!(committed.load(std::sync::atomic::Ordering::SeqCst));

    let failed = connection
        .transaction(async |tx| {
            tx.query("INSERT INTO users (email) VALUES ('b@laravel.com')")
                .insert()
                .await?;
            Err::<(), _>(laravel::Error::msg(500, "rolled back"))
        })
        .await;
    assert!(failed.is_err());
    assert_eq!(count(&app, "SELECT COUNT(*) FROM users").await?, 1);
    Ok(())
}

#[tokio::test]
async fn changed_migrations_rebuild_the_database() -> laravel::Result<()> {
    let root = TempDir::new("refresh-changed");
    let url = format!("sqlite://{}?mode=rwc", root.join("database.sqlite").display());

    let app = application(&url, users());
    assert_eq!(count(&app, "SELECT COUNT(*) FROM users").await?, 0);
    drop(app);

    let app = application(&url, audits());
    let tables = "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name IN ('users', 'audits')";
    assert_eq!(count(&app, tables).await?, 1);
    assert_eq!(count(&app, "SELECT COUNT(*) FROM audits").await?, 0);
    Ok(())
}

#[tokio::test]
async fn an_in_memory_database_is_migrated_for_each_test() -> laravel::Result<()> {
    for _ in 0..2 {
        let app = application("sqlite::memory:", users());
        let connection = app.resolve::<DatabaseManager>().await.default_connection()?;
        connection
            .query("INSERT INTO users (email) VALUES ('a@laravel.com')")
            .insert()
            .await?;
        assert_eq!(count(&app, "SELECT COUNT(*) FROM users").await?, 1);
    }
    Ok(())
}

#[test]
fn refreshing_outside_the_testing_environment_stops_the_application() {
    let error = Application::configure()
        .replace_env(Env::from_iter([("APP_ENV", "local")]))
        .refresh_database()
        .try_create()
        .expect_err("refreshing outside testing should be a startup error");

    assert_eq!(error, StartupError::RefreshDatabase("local".into()));
}

#[cfg(feature = "database-postgres")]
#[tokio::test]
#[ignore = "requires OMEGA_TEST_POSTGRES_URL pointing to a disposable database"]
async fn postgres_creates_the_database_and_a_failed_query_leaves_the_test_usable() -> laravel::Result<()> {
    let url = std::env::var("OMEGA_TEST_POSTGRES_URL")?;
    let name = format!("omega_refresh_{}", std::process::id());
    let (server, _) = url.rsplit_once('/').expect("the URL should name a database");
    let url = format!("{server}/{name}");

    for _ in 0..2 {
        let app = application(&url, users());
        let connection = app.resolve::<DatabaseManager>().await.default_connection()?;
        connection
            .query("CREATE UNIQUE INDEX users_email_unique ON users (email)")
            .statement()
            .await?;
        connection
            .query("INSERT INTO users (email) VALUES ('a@laravel.com')")
            .insert()
            .await?;
        let duplicate = connection
            .query("INSERT INTO users (email) VALUES ('a@laravel.com')")
            .insert()
            .await;
        assert!(duplicate.is_err());
        assert_eq!(count(&app, "SELECT COUNT(*) FROM users").await?, 1);
        drop(connection);
        drop(app);
    }

    let admin = Application::configure()
        .replace_env(Env::from_iter([
            ("APP_ENV", "testing"),
            ("DB_CONNECTION", "postgres"),
            ("DATABASE_URL", format!("{server}/postgres").as_str()),
        ]))
        .create();
    let connection = admin.resolve::<DatabaseManager>().await.default_connection()?;
    connection
        .query(laravel::db::sqlx::AssertSqlSafe(format!(
            "DROP DATABASE {name} WITH (FORCE)"
        )))
        .statement()
        .await?;
    Ok(())
}

#[cfg(feature = "database-mysql")]
#[tokio::test]
#[ignore = "requires OMEGA_TEST_MYSQL_URL pointing to a disposable database"]
async fn mysql_creates_the_database_and_rolls_back_each_test() -> laravel::Result<()> {
    let url = std::env::var("OMEGA_TEST_MYSQL_URL")?;
    let name = format!("omega_refresh_{}", std::process::id());
    let (server, database) = url.rsplit_once('/').expect("the URL should name a database");
    let url = format!("{server}/{name}");

    for _ in 0..2 {
        let app = application(&url, users());
        let connection = app.resolve::<DatabaseManager>().await.default_connection()?;
        connection
            .query("INSERT INTO users (id, email) VALUES (1, 'a@laravel.com')")
            .insert()
            .await?;
        assert_eq!(count(&app, "SELECT COUNT(*) FROM users").await?, 1);
        drop(connection);
        drop(app);
    }

    let admin = application(&format!("{server}/{database}"), Migrations::default());
    let connection = admin.resolve::<DatabaseManager>().await.default_connection()?;
    connection
        .query(laravel::db::sqlx::AssertSqlSafe(format!("DROP DATABASE `{name}`")))
        .statement()
        .await?;
    Ok(())
}
