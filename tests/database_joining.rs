//! Queries without `tx` join the transaction open on their connection, across the framework's
//! components: services, validation rules, awaited listeners, cursors, and nested transactions.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use laravel::Application;
use laravel::config::Env;
use laravel::config::database::ConnectionConfig;
use laravel::db::{self, sqlx::AssertSqlSafe};
use laravel::event::Event;
use laravel::http::Json;
use laravel::testing::MakesHttpRequests;
use laravel::validation::{Rule, Rules};
use serde::Deserialize;
use serde_json::json;

use crate::support::TempDir;

/// Enough rows for two and a half PostgreSQL cursor batches.
const ROWS: i64 = 2500;

fn application(connection: ConnectionConfig) -> Application {
    Application::configure()
        .replace_env(Env::default())
        .with_config(move |config, _| {
            config.database.default = "primary".into();
            config.database.connections.insert("primary".into(), connection);
            config
                .database
                .connections
                .insert("reporting".into(), ConnectionConfig::new("sqlite::memory:"));
        })
        .with_events(|events, _| {
            events.listen(audit_team);
        })
        .with_routing(|routing, _| {
            routing.api(|route| {
                route.post("/teams", store_team);
            });
        })
        .create()
}

/// One in-memory SQLite connection, so a query that took another pooled connection would wait forever.
fn sqlite() -> ConnectionConfig {
    let mut connection = ConnectionConfig::new("sqlite::memory:");
    connection.max_connections = 1;
    connection
}

async fn create_tables() -> laravel::Result<()> {
    for table in ["team_audits", "teams", "copies", "sources"] {
        let sql = format!("DROP TABLE IF EXISTS {table}");
        db::default_connection()?.query(AssertSqlSafe(sql)).statement().await?;
    }
    db::query!("CREATE TABLE teams (id INTEGER PRIMARY KEY, name VARCHAR(100) NOT NULL UNIQUE)")
        .statement()
        .await?;
    db::query!("CREATE TABLE team_audits (team_id INTEGER NOT NULL)")
        .statement()
        .await?;
    db::query!("CREATE TABLE sources (id INTEGER PRIMARY KEY)")
        .statement()
        .await?;
    db::query!("CREATE TABLE copies (id INTEGER PRIMARY KEY)")
        .statement()
        .await?;
    Ok(())
}

async fn count(table: &str) -> laravel::Result<i64> {
    let sql = format!("SELECT COUNT(*) FROM {table}");
    let rows = db::default_connection()?
        .query(AssertSqlSafe(sql))
        .scalar::<i64>()
        .await?;
    Ok(rows.unwrap_or_default())
}

#[derive(Event)]
struct TeamCreated {
    id: i64,
}

/// An awaited listener, which runs inside the dispatching transaction.
async fn audit_team(event: Event<TeamCreated>) -> laravel::Result<()> {
    let id = event.id;
    db::query!("INSERT INTO team_audits (team_id) VALUES ({id})")
        .insert()
        .await?;
    Ok(())
}

/// A service that takes no connection, and wraps its own writes in a transaction.
async fn create_team(id: i64, name: &str) -> laravel::Result<()> {
    db::transaction(async |_| {
        db::query!("INSERT INTO teams (id, name) VALUES ({id}, {name})")
            .insert()
            .await?;
        TeamCreated { id }.dispatch().await
    })
    .await
}

#[derive(Deserialize)]
struct NewTeams {
    names: Vec<String>,
}

async fn store_team(Json(input): Json<NewTeams>) -> laravel::Result<Json<serde_json::Value>> {
    db::transaction(async |_| {
        for (id, name) in (1..).zip(&input.names) {
            let rules = Rules::new().field("name", (Rule::required(), Rule::unique::<String>("teams", "name")));
            let input = serde_json::from_value(json!({ "name": name }))?;
            rules.validate(&input).await?;
            create_team(id, name).await?;
        }
        Ok(Json(
            json!({ "teams": count("teams").await?, "audits": count("team_audits").await? }),
        ))
    })
    .await
}

#[tokio::test]
async fn services_rules_and_awaited_listeners_join_the_requests_transaction() -> laravel::Result<()> {
    let app = application(sqlite());
    app.scope(create_tables).await?;

    app.post("/api/teams")
        .json(json!({ "names": ["Omega", "Classic"] }))
        .await
        .assert_ok()
        .assert_json(json!({ "teams": 2, "audits": 2 }));

    // The unique rule sees the row this transaction inserted, so the request fails and rolls back...
    app.scope(async || db::query!("DELETE FROM teams").delete().await)
        .await?;
    app.scope(async || db::query!("DELETE FROM team_audits").delete().await)
        .await?;
    app.post("/api/teams")
        .json(json!({ "names": ["Rust", "Rust"] }))
        .await
        .assert_status(422)
        .assert_see("has already been taken");

    assert_eq!(app.scope(async || count("teams").await).await?, 0);
    assert_eq!(app.scope(async || count("team_audits").await).await?, 0);
    Ok(())
}

#[tokio::test]
async fn query_info_records_which_queries_joined_and_other_connections_keep_their_pools() -> laravel::Result<()> {
    let app = application(sqlite());
    let queries = Arc::new(Mutex::new(Vec::new()));

    app.scope({
        let queries = Arc::clone(&queries);
        async move || {
            create_tables().await?;
            db::listen(move |query| {
                queries
                    .lock()
                    .unwrap()
                    .push((query.connection.clone(), query.sql.clone(), query.joined_transaction));
            });
            db::transaction(async |tx| {
                db::query!(tx, "SELECT 1").scalar::<i64>().await?;
                db::query!("SELECT 2").scalar::<i64>().await?;
                db::connection("reporting")?.query("SELECT 3").scalar::<i64>().await?;
                Ok(())
            })
            .await
        }
    })
    .await?;

    let queries = queries.lock().unwrap().clone();
    let expected = [
        ("primary", "SELECT 1", false),
        ("primary", "SELECT 2", true),
        ("reporting", "SELECT 3", false),
    ];
    let queries: Vec<_> = queries.iter().map(|(c, s, j)| (c.as_str(), s.as_str(), *j)).collect();
    assert_eq!(queries, expected);
    Ok(())
}

#[tokio::test]
async fn concurrent_joined_queries_take_turns_on_the_transactions_connection() -> laravel::Result<()> {
    let app = application(sqlite());

    app.scope(async || {
        create_tables().await?;
        db::transaction(async |_| {
            db::query!("INSERT INTO sources (id) VALUES (1)").insert().await?;
            let joined = laravel::task::try_join!(count("sources"), count("sources"), count("sources"));
            let counts = tokio::time::timeout(Duration::from_secs(5), async { joined })
                .await
                .expect("joined queries must not wait on each other forever")?;
            assert_eq!(counts, (1, 1, 1));
            Ok(())
        })
        .await
    })
    .await
}

#[tokio::test]
async fn nested_transactions_are_savepoints_and_concurrent_ones_fail_without_hanging() -> laravel::Result<()> {
    let app = application(sqlite());

    app.scope(async || {
        create_tables().await?;
        db::transaction(async |_| {
            db::query!("INSERT INTO sources (id) VALUES (1)").insert().await?;
            let failed: laravel::Result<()> = db::transaction(async |tx| {
                assert_eq!(tx.level(), 2);
                db::query!("INSERT INTO sources (id) VALUES (2)").insert().await?;
                Err(laravel::Error::msg(409, "Discard the savepoint"))
            })
            .await;
            assert_eq!(failed.unwrap_err().status().as_u16(), 409);
            db::transaction(async |_| {
                db::query!("INSERT INTO sources (id) VALUES (3)")
                    .insert()
                    .await
                    .map(drop)
            })
            .await?;
            Ok(())
        })
        .await?;
        let ids: Vec<i64> = db::query!("SELECT id FROM sources ORDER BY id")
            .select()
            .await?
            .iter()
            .map(|row| row.try_get(0))
            .collect::<laravel::Result<_>>()?;
        assert_eq!(ids, [1, 3]);

        // A second `join!` branch nests inside the first branch's open savepoint, so the first can't
        // release its own. The branch fails with an error that names the fix, and the transaction is
        // discarded, because its savepoints no longer match their owners...
        let errors = Mutex::new(Vec::new());
        let concurrent = db::transaction(async |_| {
            let (first, second) = tokio::join!(
                db::transaction(async |_| count("sources").await.map(drop)),
                db::transaction(async |_| count("sources").await.map(drop)),
            );
            let failures = [first, second].into_iter().filter_map(Result::err);
            errors.lock().unwrap().extend(failures.map(|error| error.to_string()));
            Ok(())
        });
        let concurrent = tokio::time::timeout(Duration::from_secs(5), concurrent)
            .await
            .expect("concurrent savepoints on one connection must not hang");
        assert!(concurrent.is_err(), "the transaction is discarded");
        let errors = errors.into_inner().unwrap();
        assert!(
            errors
                .iter()
                .any(|error| error.contains("concurrently") && error.contains("join!")),
            "a branch fails with an error that names the fix: {errors:?}"
        );
        let reconnected = db::query!("SELECT 1").scalar::<i64>().await?;
        assert_eq!(reconnected, Some(1), "the pool replaces the discarded connection");
        Ok(())
    })
    .await
}

#[tokio::test]
async fn spawned_tasks_fail_to_join_and_background_work_runs_outside() -> laravel::Result<()> {
    let app = application(sqlite());

    app.scope(async || {
        create_tables().await?;
        let rolled_back: laravel::Result<()> = db::transaction(async |_| {
            let spawned = laravel::task::spawn(count("sources")).await?;
            let error = spawned.expect_err("a spawned task's query can't join the transaction");
            assert!(error.to_string().contains("another task"), "{error}");
            assert!(error.to_string().contains("task::background"), "{error}");

            laravel::task::background(async {
                db::query!("INSERT INTO sources (id) VALUES (7)").insert().await?;
                Ok(())
            })?;
            Err(laravel::Error::msg(409, "Roll back"))
        })
        .await;
        assert_eq!(rolled_back.unwrap_err().status().as_u16(), 409);

        for _ in 0..200 {
            if count("sources").await? == 1 {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the background insert ran outside the rolled-back transaction");
    })
    .await
}

#[tokio::test]
async fn native_access_and_the_outside_transaction_opt_out() -> laravel::Result<()> {
    let directory = TempDir::new("database-joining-outside");
    let file = directory.join("app.sqlite");
    let app = application(ConnectionConfig::new(format!("sqlite://{}?mode=rwc", file.display())));

    app.scope(async || {
        create_tables().await?;
        db::default_connection_for::<db::sqlx::Sqlite>()?
            .transaction(async |tx| {
                let native = tx.native().await;
                let error = count("sources")
                    .await
                    .expect_err("a joined query can't wait for the native guard");
                assert!(error.to_string().contains("Transaction::native"), "{error}");
                drop(native);

                db::query!("INSERT INTO sources (id) VALUES (1)").insert().await?;
                let outside = db::default_connection()?.outside_transaction();
                let rows = outside.query("SELECT COUNT(*) FROM sources").scalar::<i64>().await?;
                assert_eq!(
                    rows,
                    Some(0),
                    "the opt-out doesn't see the transaction's uncommitted row"
                );
                assert_eq!(count("sources").await?, 1);
                Ok(())
            })
            .await
    })
    .await
}

/// Insert a row for each of `ROWS` rows a cursor streams, inside a transaction, and roll it back.
async fn cursor_contract() -> laravel::Result<()> {
    create_tables().await?;
    db::query!(
        "INSERT INTO sources (id) WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 50) \
         SELECT (a.i - 1) * 50 + b.i FROM n a CROSS JOIN n b"
    )
    .insert()
    .await?;
    assert_eq!(count("sources").await?, ROWS);

    let postgres = matches!(db::default_connection()?.driver(), db::Driver::Postgres);
    let rolled_back: laravel::Result<()> = db::transaction(async |tx| {
        let copied = db::query!(tx, "SELECT id FROM sources ORDER BY id").each(async |row| {
            let id: i64 = row.try_get(0)?;
            db::query!("INSERT INTO copies (id) VALUES ({id})").insert().await?;
            if postgres && id == 1 {
                let open = db::query!("SELECT COUNT(*) FROM pg_cursors WHERE name LIKE 'omega_cursor_%'")
                    .scalar::<i64>()
                    .await?;
                assert_eq!(open, Some(1), "PostgreSQL reads through a server-side cursor");
            }
            Ok(())
        });
        tokio::time::timeout(Duration::from_secs(60), copied)
            .await
            .expect("a joined query inside a cursor's callback must not wait for the cursor")?;
        assert_eq!(count("copies").await?, ROWS);
        if postgres {
            let mut deleted = Vec::new();
            let mut cursor =
                db::query!("WITH d AS (DELETE FROM copies WHERE id <= 2 RETURNING id) SELECT id FROM d ORDER BY id")
                    .cursor();
            while let Some(row) = futures_util::TryStreamExt::try_next(&mut cursor).await? {
                deleted.push(row.try_get::<i64>(0)?);
            }
            drop(cursor);
            assert_eq!(
                deleted,
                [1, 2],
                "a cursor over a data-modifying `WITH` works in a transaction"
            );
        }
        if postgres {
            let open = db::query!("SELECT COUNT(*) FROM pg_cursors WHERE name LIKE 'omega_cursor_%'")
                .scalar::<i64>()
                .await?;
            assert_eq!(open, Some(0), "the cursor closes when it finishes");
        }
        Err(laravel::Error::msg(409, "Roll back"))
    })
    .await;
    assert_eq!(rolled_back.unwrap_err().status().as_u16(), 409);
    assert_eq!(count("copies").await?, 0);
    Ok(())
}

/// A failed statement in a savepoint leaves the outer transaction usable once the savepoint rolls
/// back, including on PostgreSQL, which aborts the transaction until then.
async fn savepoint_recovery_contract() -> laravel::Result<()> {
    create_tables().await?;
    db::transaction(async |_| {
        db::query!("INSERT INTO sources (id) VALUES (1)").insert().await?;
        let failed =
            db::transaction(async |_| db::query!("SELECT * FROM missing_table").select().await.map(drop)).await;
        assert!(failed.is_err(), "the table is missing");
        db::query!("INSERT INTO sources (id) VALUES (2)").insert().await?;
        Ok(())
    })
    .await?;
    assert_eq!(count("sources").await?, 2);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sqlite_cursor_callbacks_and_savepoints_join_the_transaction() -> laravel::Result<()> {
    let app = application(sqlite());
    app.scope(cursor_contract).await?;
    app.scope(savepoint_recovery_contract).await
}

#[cfg(feature = "database-postgres")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires OMEGA_TEST_POSTGRES_URL pointing to a disposable database"]
async fn postgres_cursor_callbacks_and_savepoints_join_the_transaction() -> laravel::Result<()> {
    let app = application(ConnectionConfig::new(std::env::var("OMEGA_TEST_POSTGRES_URL")?));
    app.scope(cursor_contract).await?;
    app.scope(savepoint_recovery_contract).await
}

#[cfg(feature = "database-mysql")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires OMEGA_TEST_MYSQL_URL pointing to a disposable database"]
async fn mysql_cursor_callbacks_and_savepoints_join_the_transaction() -> laravel::Result<()> {
    let app = application(ConnectionConfig::new(std::env::var("OMEGA_TEST_MYSQL_URL")?));
    app.scope(cursor_contract).await?;
    app.scope(savepoint_recovery_contract).await
}
