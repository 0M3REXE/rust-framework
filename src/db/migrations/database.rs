//! Dropping every table in a database, for `migrate:fresh`.

use crate::Result;
#[cfg(any(feature = "database-mysql", feature = "database-sqlite"))]
use crate::db::sqlx;
use crate::db::sqlx::AssertSqlSafe;
use crate::db::{AnyConnection, Driver};

/// Drop every table in the connection's database, including tables no migration created, and
/// return how many there were. Foreign keys between the tables don't stop the drop.
pub(super) async fn drop_all_tables(connection: &AnyConnection) -> Result<usize> {
    let tables = tables(connection).await?;
    if tables.is_empty() {
        return Ok(0);
    }

    match connection.driver() {
        Driver::Postgres => {
            let sql = format!("DROP TABLE {} CASCADE", tables.join(", "));
            connection.query(AssertSqlSafe(sql)).statement().await?;
        }
        #[cfg(feature = "database-mysql")]
        Driver::MySql => {
            // Foreign key checks are a session setting, so they're turned off and back on with the
            // drop, on one physical connection.
            let mut native = connection.typed::<sqlx::MySql>()?.acquire().await?;
            let dropped = sqlx::raw_sql(AssertSqlSafe(format!(
                "SET FOREIGN_KEY_CHECKS = 0; DROP TABLE {}",
                tables.join(", ")
            )))
            .execute(&mut *native)
            .await;
            let restored = sqlx::raw_sql("SET FOREIGN_KEY_CHECKS = 1").execute(&mut *native).await;
            dropped?;
            restored?;
        }
        #[cfg(feature = "database-sqlite")]
        Driver::Sqlite => {
            // SQLite ignores `PRAGMA foreign_keys` inside a transaction, so this runs on one physical
            // connection outside any, and restores the setting it found.
            let mut native = connection.typed::<sqlx::Sqlite>()?.acquire().await?;
            let enforced: bool = sqlx::query_scalar("PRAGMA foreign_keys")
                .fetch_one(&mut *native)
                .await?;
            sqlx::raw_sql("PRAGMA foreign_keys = OFF").execute(&mut *native).await?;
            let mut dropped = Ok(());
            for table in &tables {
                dropped = sqlx::raw_sql(AssertSqlSafe(format!("DROP TABLE {table}")))
                    .execute(&mut *native)
                    .await
                    .map(drop);
                if dropped.is_err() {
                    break;
                }
            }
            if enforced {
                sqlx::raw_sql("PRAGMA foreign_keys = ON").execute(&mut *native).await?;
            }
            dropped?;
        }
        #[cfg_attr(
            all(feature = "database-mysql", feature = "database-sqlite"),
            expect(unreachable_patterns, reason = "every driver is enabled")
        )]
        _ => unreachable!("a connection's driver is always an enabled one"),
    }

    Ok(tables.len())
}

/// The connection's tables, as quoted identifiers. On PostgreSQL, the tables in every schema on the
/// search path, except PostGIS's `spatial_ref_sys`.
async fn tables(connection: &AnyConnection) -> Result<Vec<String>> {
    let sql = match connection.driver() {
        Driver::Postgres => {
            "SELECT quote_ident(schemaname) || '.' || quote_ident(tablename) AS name FROM pg_tables \
             WHERE schemaname = ANY (current_schemas(false)) AND tablename <> 'spatial_ref_sys' ORDER BY name"
        }
        Driver::MySql => {
            "SELECT CONCAT('`', REPLACE(table_name, '`', '``'), '`') AS name FROM information_schema.tables \
             WHERE table_schema = DATABASE() AND table_type = 'BASE TABLE' ORDER BY name"
        }
        Driver::Sqlite => {
            "SELECT '\"' || REPLACE(name, '\"', '\"\"') || '\"' AS name FROM sqlite_master \
             WHERE type = 'table' AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' ORDER BY name"
        }
    };
    let rows = connection.query(sql).use_write_connection().select().await?;
    rows.iter().map(|row| row.try_get("name")).collect()
}
