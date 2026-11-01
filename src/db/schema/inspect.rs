//! Reading what tables, columns, and indexes a database has.

use std::panic::Location;

use futures_util::future::BoxFuture;

use super::{On, Schema};
use crate::Result;
use crate::db::template::quote;
use crate::db::{AnyRow, Driver};

/// A table, from [`Schema::tables`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Table {
    /// The table's name.
    pub name: String,
    /// The PostgreSQL schema or the MySQL or MariaDB database the table is in. On SQLite, it's
    /// `main`.
    pub schema: String,
}

/// A column, from [`Schema::columns`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Column {
    /// The column's name.
    pub name: String,
    /// The column's type as the database names it, such as `character varying(255)` on
    /// PostgreSQL and `varchar(255)` on MySQL.
    pub type_name: String,
    /// Whether the column allows NULL.
    pub nullable: bool,
    /// The column's default as SQL, as the database reports it.
    pub default: Option<String>,
    /// Whether the database generates the column's values from a sequence.
    pub auto_increment: bool,
    /// The column's comment, on PostgreSQL, MySQL, and MariaDB.
    pub comment: Option<String>,
}

/// An index or primary key, from [`Schema::indexes`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Index {
    /// The index's name. A SQLite table whose key is its `integer primary key` column has a
    /// primary key named `primary`.
    pub name: String,
    /// The indexed columns, in order. An index on expressions, such as a PostgreSQL full-text
    /// index, has none.
    pub columns: Vec<String>,
    /// Whether the index allows each value only once.
    pub unique: bool,
    /// Whether the index is the table's primary key.
    pub primary: bool,
}

impl<'a> Schema<'a> {
    /// Whether a table exists. A name such as `"analytics.events"` looks in another PostgreSQL
    /// schema, MySQL database, or attached SQLite database.
    ///
    /// # Errors
    /// Fails on query errors.
    #[track_caller]
    pub fn has_table(self, table: impl Into<String>) -> BoxFuture<'a, Result<bool>> {
        let location = Location::caller();
        let table = table.into();
        let mut on = self.on;
        Box::pin(async move {
            let driver = on.driver();
            let query = match driver {
                Driver::Postgres => on
                    .query("select count(*) from pg_class where oid = to_regclass($1) and relkind in ('r', 'p')".into())
                    .bind(quote(driver, &table)),
                Driver::MySql | Driver::MariaDb => {
                    let (schema, name) = split(&table);
                    on.query(
                        "select count(*) from information_schema.tables where table_schema = coalesce(?, database()) \
                         and table_name = ? and table_type in ('BASE TABLE', 'SYSTEM VERSIONED')"
                            .into(),
                    )
                    .bind(schema.map(str::to_owned))
                    .bind(name.to_owned())
                }
                Driver::Sqlite => {
                    let (schema, name) = split(&table);
                    let master = format!("{}.sqlite_master", quote(driver, schema.unwrap_or("main")));
                    on.query(format!(
                        "select count(*) from {master} where type = 'table' and name = ? collate nocase"
                    ))
                    .bind(name.to_owned())
                }
            };
            let count = query.at(location).scalar::<i64>().await?;
            Ok(count.unwrap_or(0) > 0)
        })
    }

    /// Whether a table has a column, ignoring case.
    ///
    /// # Errors
    /// Fails on query errors.
    #[track_caller]
    pub fn has_column(self, table: impl Into<String>, column: impl Into<String>) -> BoxFuture<'a, Result<bool>> {
        let columns = self.columns(table);
        let column = column.into();
        Box::pin(async move {
            Ok(columns
                .await?
                .iter()
                .any(|other| other.name.eq_ignore_ascii_case(&column)))
        })
    }

    /// Whether a table has an index or primary key with this name, ignoring case.
    ///
    /// # Errors
    /// Fails on query errors.
    #[track_caller]
    pub fn has_index(self, table: impl Into<String>, index: impl Into<String>) -> BoxFuture<'a, Result<bool>> {
        let indexes = self.indexes(table);
        let index = index.into();
        Box::pin(async move {
            Ok(indexes
                .await?
                .iter()
                .any(|other| other.name.eq_ignore_ascii_case(&index)))
        })
    }

    /// The tables of the PostgreSQL schemas on the search path, of the connection's MySQL or
    /// MariaDB database, or of the SQLite `main` database, by name.
    ///
    /// ```no_run
    /// # async fn example(db: &laravel::db::AnyConnection) -> laravel::Result<()> {
    /// let names: Vec<String> = db.schema().tables().await?.into_iter().map(|table| table.name).collect();
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    /// Fails on query errors.
    #[track_caller]
    pub fn tables(self) -> BoxFuture<'a, Result<Vec<Table>>> {
        let location = Location::caller();
        let mut on = self.on;
        Box::pin(async move {
            let sql = match on.driver() {
                Driver::Postgres => {
                    "select c.relname as name, n.nspname as schema from pg_class c \
                     join pg_namespace n on n.oid = c.relnamespace \
                     where c.relkind in ('r', 'p') and n.nspname = any(current_schemas(false)) \
                     order by n.nspname, c.relname"
                }
                Driver::MySql | Driver::MariaDb => {
                    "select table_name as `name`, table_schema as `schema` from information_schema.tables \
                     where table_schema = database() and table_type in ('BASE TABLE', 'SYSTEM VERSIONED') \
                     order by table_name"
                }
                Driver::Sqlite => {
                    "select name, 'main' as schema from main.sqlite_master \
                     where type = 'table' and name not like 'sqlite\\_%' escape '\\' order by name"
                }
            };
            let rows = on.query(sql.into()).at(location).select().await?;
            rows.iter()
                .map(|row| {
                    Ok(Table {
                        name: row.try_get("name")?,
                        schema: row.try_get("schema")?,
                    })
                })
                .collect::<Result<_>>()
                .map_err(|error: crate::Error| error.at(location))
        })
    }

    /// A table's columns, in order.
    ///
    /// ```no_run
    /// # async fn example(db: &laravel::db::AnyConnection) -> laravel::Result<()> {
    /// for column in db.schema().columns("users").await? {
    ///     println!("{} {} {}", column.name, column.type_name, if column.nullable { "null" } else { "not null" });
    /// }
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    /// Fails on query errors. A missing table has no columns.
    #[track_caller]
    pub fn columns(self, table: impl Into<String>) -> BoxFuture<'a, Result<Vec<Column>>> {
        let location = Location::caller();
        let table = table.into();
        let mut on = self.on;
        Box::pin(async move {
            let driver = on.driver();
            let query = match driver {
                Driver::Postgres => on
                    .query(
                        "select a.attname as name, format_type(a.atttypid, a.atttypmod) as type_name, \
                         (not a.attnotnull)::int as nullable, \
                         case when a.attgenerated = '' then pg_get_expr(d.adbin, d.adrelid) end as default_value, \
                         (a.attidentity <> '' or coalesce(pg_get_expr(d.adbin, d.adrelid) like 'nextval(%', false))::int \
                         as auto_increment, col_description(a.attrelid, a.attnum) as comment \
                         from pg_attribute a left join pg_attrdef d on d.adrelid = a.attrelid and d.adnum = a.attnum \
                         where a.attrelid = to_regclass($1) and a.attnum > 0 and not a.attisdropped order by a.attnum"
                            .into(),
                    )
                    .bind(quote(driver, &table)),
                Driver::MySql | Driver::MariaDb => {
                    let (schema, name) = split(&table);
                    on.query(
                        "select column_name as `name`, column_type as `type_name`, (is_nullable = 'YES') as `nullable`, \
                         column_default as `default_value`, (extra like '%auto_increment%') as `auto_increment`, \
                         nullif(column_comment, '') as `comment` from information_schema.columns \
                         where table_schema = coalesce(?, database()) and table_name = ? order by ordinal_position"
                            .into(),
                    )
                    .bind(schema.map(str::to_owned))
                    .bind(name.to_owned())
                }
                Driver::Sqlite => {
                    let (schema, name) = split(&table);
                    let schema = schema.unwrap_or("main");
                    let master = format!("{}.sqlite_master", quote(driver, schema));
                    on.query(format!(
                        "select name, type as type_name, (\"notnull\" = 0) as nullable, dflt_value as default_value, \
                         (pk = 1 and lower(type) = 'integer' and (select sql from {master} where type = 'table' \
                         and name = ?1 collate nocase) like '%autoincrement%') as auto_increment, null as comment \
                         from pragma_table_xinfo(?1, ?2) where hidden <> 1 order by cid"
                    ))
                    .bind(name.to_owned())
                    .bind(schema.to_owned())
                }
            };
            let rows = query.at(location).select().await?;
            rows.iter()
                .map(|row| column(driver, row))
                .collect::<Result<_>>()
                .map_err(|error| error.at(location))
        })
    }

    /// A table's indexes and primary key, by name.
    ///
    /// # Errors
    /// Fails on query errors. A missing table has no indexes.
    #[track_caller]
    pub fn indexes(self, table: impl Into<String>) -> BoxFuture<'a, Result<Vec<Index>>> {
        let location = Location::caller();
        let table = table.into();
        let mut on = self.on;
        Box::pin(async move {
            let driver = on.driver();
            let mut indexes = indexes(&mut on, driver, &table, location).await?;
            if driver == Driver::Sqlite && !indexes.iter().any(|index| index.primary) {
                let primary = rowid_key(&mut on, &table, location).await?;
                if !primary.is_empty() {
                    indexes.push(Index {
                        name: "primary".into(),
                        columns: primary,
                        unique: true,
                        primary: true,
                    });
                    indexes.sort_by(|a, b| a.name.cmp(&b.name));
                }
            }

            Ok(indexes)
        })
    }
}

async fn indexes(
    on: &mut On<'_>,
    driver: Driver,
    table: &str,
    location: &'static Location<'static>,
) -> Result<Vec<Index>> {
    let query = match driver {
        Driver::Postgres => on
            .query(
                "select ic.relname as name, (select string_agg(a.attname, ',' order by k.position) \
                 from unnest(i.indkey::int2[]) with ordinality as k(attnum, position) \
                 join pg_attribute a on a.attrelid = i.indrelid and a.attnum = k.attnum) as columns, \
                 i.indisunique::int as is_unique, i.indisprimary::int as is_primary \
                 from pg_index i join pg_class ic on ic.oid = i.indexrelid \
                 where i.indrelid = to_regclass($1) order by ic.relname"
                    .into(),
            )
            .bind(quote(driver, table)),
        Driver::MySql | Driver::MariaDb => {
            let (schema, name) = split(table);
            on.query(
                "select index_name as `name`, group_concat(column_name order by seq_in_index separator ',') as `columns`, \
                 (min(non_unique) = 0) as `is_unique`, (index_name = 'PRIMARY') as `is_primary` \
                 from information_schema.statistics where table_schema = coalesce(?, database()) and table_name = ? \
                 group by index_name order by index_name"
                    .into(),
            )
            .bind(schema.map(str::to_owned))
            .bind(name.to_owned())
        }
        Driver::Sqlite => {
            let (schema, name) = split(table);
            on.query(
                "select l.name as name, (select group_concat(name, ',') from \
                 (select name from pragma_index_info(l.name, ?2) order by seqno)) as columns, \
                 l.\"unique\" as is_unique, (l.origin = 'pk') as is_primary \
                 from pragma_index_list(?1, ?2) l order by l.name"
                    .into(),
            )
            .bind(name.to_owned())
            .bind(schema.unwrap_or("main").to_owned())
        }
    };
    let rows = query.at(location).select().await?;
    rows.iter()
        .map(|row| {
            let columns: Option<String> = row.try_get("columns")?;
            Ok(Index {
                name: row.try_get("name")?,
                columns: columns
                    .map(|columns| columns.split(',').map(str::to_owned).collect())
                    .unwrap_or_default(),
                unique: row.try_get::<i64>("is_unique")? != 0,
                primary: row.try_get::<i64>("is_primary")? != 0,
            })
        })
        .collect::<Result<_>>()
        .map_err(|error| error.at(location))
}

/// The columns of a SQLite primary key that's the table's rowid, which has no index of its own.
async fn rowid_key(on: &mut On<'_>, table: &str, location: &'static Location<'static>) -> Result<Vec<String>> {
    let (schema, name) = split(table);
    on.query("select name from pragma_table_xinfo(?, ?) where pk > 0 order by pk".into())
        .bind(name.to_owned())
        .bind(schema.unwrap_or("main").to_owned())
        .at(location)
        .select_as()
        .await
}

fn column(driver: Driver, row: &AnyRow) -> Result<Column> {
    let mut default: Option<String> = row.try_get("default_value")?;
    // MariaDB reports a column without a default as defaulting to NULL.
    if driver == Driver::MariaDb && default.as_deref() == Some("NULL") {
        default = None;
    }

    Ok(Column {
        name: row.try_get("name")?,
        type_name: row.try_get("type_name")?,
        nullable: row.try_get::<i64>("nullable")? != 0,
        default,
        auto_increment: row.try_get::<Option<i64>>("auto_increment")?.unwrap_or(0) != 0,
        comment: row.try_get("comment")?,
    })
}

/// A table's schema, when it's qualified, and its name.
fn split(table: &str) -> (Option<&str>, &str) {
    match table.split_once('.') {
        Some((schema, name)) => (Some(schema), name),
        None => (None, table),
    }
}
