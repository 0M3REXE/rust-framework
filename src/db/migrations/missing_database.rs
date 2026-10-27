//! Creating a missing PostgreSQL or MySQL database, for `migrate` and `migrate:fresh`.

use std::path::Path;

use crate::config::database::{ConnectionConfig, Source};
use crate::db::sqlx::{self, AssertSqlSafe};
use crate::db::{AnyConnection, Backend, DatabaseManager, Driver};
use crate::{Error, Result};

/// A connection whose PostgreSQL or MySQL database doesn't exist, and the way to create it.
pub(super) struct MissingDatabase {
    /// The database's name.
    pub(super) name: String,
    driver: Driver,
    /// The same server and credentials, connecting to a database that always exists.
    server: ConnectionConfig,
}

impl MissingDatabase {
    /// The connection's database, when `error` says it doesn't exist. Other errors return `None`.
    pub(super) fn from_error(connection: &AnyConnection, error: &Error) -> Result<Option<Self>> {
        let error = error
            .downcast_ref::<sqlx::Error>()
            .and_then(sqlx::Error::as_database_error);
        let missing = match connection.driver() {
            #[cfg(feature = "database-postgres")]
            Driver::Postgres => error
                .and_then(|error| error.try_downcast_ref::<sqlx::postgres::PgDatabaseError>())
                .is_some_and(|error| error.code() == "3D000"),
            #[cfg(feature = "database-mysql")]
            Driver::MySql => error
                .and_then(|error| error.try_downcast_ref::<sqlx::mysql::MySqlDatabaseError>())
                .is_some_and(|error| error.number() == 1049),
            _ => false,
        };
        if !missing {
            return Ok(None);
        }

        // The writer's URL replaces the source's. Its hosts keep the source's database.
        let mut server = connection.configuration().clone();
        let source = match server.write.as_mut().and_then(|write| write.url.take()) {
            Some(url) => Source::Url(url),
            None => server.source.clone(),
        };
        server.read = None;
        server.init_sql.clear();
        server.max_connections = 1;

        let (name, source) = match connection.driver() {
            #[cfg(feature = "database-postgres")]
            Driver::Postgres => {
                let options = <sqlx::Postgres as Backend>::options(&source, Path::new(""), None)?;
                let name = database_name(options.get_database())?;
                (name, Source::Postgres(options.database("postgres")))
            }
            #[cfg(feature = "database-mysql")]
            Driver::MySql => {
                let options = <sqlx::MySql as Backend>::options(&source, Path::new(""), None)?;
                let name = database_name(options.get_database())?;
                // Every MySQL and MariaDB account can open `information_schema`.
                (name, Source::MySql(options.database("information_schema")))
            }
            _ => unreachable!("only PostgreSQL and MySQL report a missing database"),
        };
        server.source = source;

        Ok(Some(Self {
            name,
            driver: connection.driver(),
            server,
        }))
    }

    /// Create the database on its server.
    pub(super) async fn create(self, manager: &DatabaseManager) -> Result<()> {
        match self.driver {
            #[cfg(feature = "database-postgres")]
            Driver::Postgres => {
                let sql = format!("CREATE DATABASE \"{}\"", self.name.replace('"', "\"\""));
                create(manager.connect_for::<sqlx::Postgres>(self.server)?.into(), sql).await
            }
            #[cfg(feature = "database-mysql")]
            Driver::MySql => {
                let sql = format!("CREATE DATABASE IF NOT EXISTS `{}`", self.name.replace('`', "``"));
                create(manager.connect_for::<sqlx::MySql>(self.server)?.into(), sql).await
            }
            _ => unreachable!("only PostgreSQL and MySQL databases are created"),
        }
    }
}

async fn create(server: AnyConnection, sql: String) -> Result<()> {
    let created = server.query(AssertSqlSafe(sql)).statement().await.map(drop);
    server.close().await;
    created
}

fn database_name(name: Option<&str>) -> Result<String> {
    name.map(str::to_owned)
        .ok_or_else(|| Error::msg(500, "the database connection doesn't name a database to create"))
}
