use std::fmt::Write;

use super::sqlx::AssertSqlSafe;
use super::{AnyConnection, AnyQuery, Driver};

/// Prepare SQL written with `{name}` identifiers and `?` placeholders for the connection's
/// driver. The function replaces each name with its quoted identifier, or quotes the name itself
/// when `identifiers` doesn't map it, and numbers placeholders on PostgreSQL. Check identifiers
/// with [`is_identifier_path`] first.
pub(crate) fn prepare(connection: &AnyConnection, template: &str, identifiers: &[(&str, &str)]) -> AnyQuery<'static> {
    connection.query(AssertSqlSafe(render(connection.driver(), template, identifiers)))
}

pub(crate) fn render(driver: Driver, template: &str, identifiers: &[(&str, &str)]) -> String {
    let mut sql = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        sql.push_str(&rest[..start]);
        rest = &rest[start + 1..];
        match rest.split_once('}') {
            Some((name, after)) if !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') => {
                let identifier = identifiers
                    .iter()
                    .find_map(|&(mapped, identifier)| (mapped == name).then_some(identifier))
                    .unwrap_or(name);
                sql.push_str(&quote(driver, identifier));
                rest = after;
            }
            _ => sql.push('{'),
        }
    }
    sql.push_str(rest);
    if driver == Driver::Postgres {
        sql = numbered_placeholders(&sql);
    }

    sql
}

/// Quote an identifier, optionally schema-qualified, for the driver. Check it with [`is_identifier_path`] first.
pub(crate) fn quote(driver: Driver, identifier: &str) -> String {
    let mut quoted = String::with_capacity(identifier.len() + 2);
    for (index, part) in identifier.split('.').enumerate() {
        if index > 0 {
            quoted.push('.');
        }
        push_quoted(&mut quoted, driver, part);
    }

    quoted
}

/// Append one quoted identifier, doubling any quote character inside it, so a name never becomes SQL syntax.
pub(crate) fn push_quoted(sql: &mut String, driver: Driver, name: &str) {
    // SQLite reads a double-quoted name it can't resolve as a string literal, so a misspelled
    // column would match nothing instead of failing. It never reads a backtick-quoted name that way.
    let quote = match driver {
        Driver::MySql | Driver::MariaDb | Driver::Sqlite => '`',
        Driver::Postgres => '"',
    };
    sql.push(quote);
    for c in name.chars() {
        if c == quote {
            sql.push(quote);
        }
        sql.push(c);
    }
    sql.push(quote);
}

pub(crate) fn is_identifier_path(table: &str) -> bool {
    let is_identifier = |part: &str| {
        part.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    };

    table.split('.').count() <= 2 && table.split('.').all(is_identifier)
}

fn numbered_placeholders(sql: &str) -> String {
    let mut numbered = String::with_capacity(sql.len() + 8);
    let mut count = 0;
    for c in sql.chars() {
        if c == '?' {
            count += 1;
            let _ = write!(numbered, "${count}");
        } else {
            numbered.push(c);
        }
    }

    numbered
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_are_identifiers_optionally_qualified_by_a_schema() {
        assert!(is_identifier_path("cache"));
        assert!(is_identifier_path("_cache_2"));
        assert!(is_identifier_path("app.cache"));
        assert!(!is_identifier_path(""));
        assert!(!is_identifier_path("2cache"));
        assert!(!is_identifier_path("cache entries"));
        assert!(!is_identifier_path("a.b.c"));
        assert!(!is_identifier_path("cache\"; DROP TABLE users; --"));
        assert!(!is_identifier_path("app."));
    }

    #[test]
    fn names_are_quoted_and_postgres_placeholders_are_numbered() {
        let template = "SELECT {payload} FROM {table} WHERE {id} = ? AND data = '{}' AND attempts < ?";
        let identifiers = [("table", "app.jobs"), ("id", "job_id")];

        assert_eq!(
            render(Driver::MySql, template, &identifiers),
            "SELECT `payload` FROM `app`.`jobs` WHERE `job_id` = ? AND data = '{}' AND attempts < ?"
        );
        assert_eq!(
            render(Driver::Postgres, template, &identifiers),
            r#"SELECT "payload" FROM "app"."jobs" WHERE "job_id" = $1 AND data = '{}' AND attempts < $2"#
        );
    }
}
