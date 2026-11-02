use std::panic::Location;

use serde::de::DeserializeOwned;
use serde_json::Value;

use super::Field;
use super::messages::Message;
use crate::db::template::{is_identifier_path, prepare};
use crate::db::{self, Driver};

/// A [`Rule::unique`](super::Rule::unique) rule, with the row it skips. It converts into a
/// [`Rule`](super::Rule).
///
/// ```
/// use laravel::validation::{Rule, Rules};
///
/// let rules = Rules::new().field("email", [Rule::unique::<String>("users", "email").ignore_user()]);
/// ```
#[derive(Clone, Debug)]
pub struct Unique {
    lookup: Lookup,
    ignore: Option<Ignore>,
    ignore_column: String,
}

/// The table and column that a [`Rule::exists`](super::Rule::exists) rule checks.
#[derive(Clone, Debug)]
pub(super) struct Exists(Lookup);

#[derive(Clone, Debug)]
struct Lookup {
    table: String,
    column: String,
    bind: fn(&Value) -> Option<db::Value<'static>>,
    /// Where the application declared the rule, which its errors point to.
    declared: &'static Location<'static>,
}

/// Where a [`Unique`] rule finds the ID of the row it skips.
#[derive(Clone, Debug)]
enum Ignore {
    User,
    Route(String),
    Id(db::Value<'static>),
}

/// The ID of the row to skip. The rule compares text from the request with the column as text, so
/// it matches integer, UUID, and text keys. It compares a typed ID with the column directly.
enum Ignored {
    Text(String),
    Value(db::Value<'static>),
}

impl Unique {
    #[track_caller]
    pub(super) fn new<T: DeserializeOwned + Into<db::Value<'static>>>(table: String, column: String) -> Self {
        Self {
            lookup: Lookup::new::<T>(table, column),
            ignore: None,
            ignore_column: "id".to_owned(),
        }
    }

    /// Skip the row with this ID, such as the team a handler is updating. A null ID, such as
    /// `None::<i64>`, skips no row.
    ///
    /// ```
    /// use laravel::validation::Rule;
    ///
    /// # let team_id = 7_i64;
    /// let rule = Rule::unique::<String>("teams", "name").ignore(team_id);
    /// ```
    #[must_use]
    pub fn ignore(mut self, id: impl Into<db::Value<'static>>) -> Self {
        self.ignore = Some(Ignore::Id(id.into()));
        self
    }

    /// Skip the logged-in user's row, so a user can keep their own email address. Guests skip no row.
    #[must_use]
    pub fn ignore_user(mut self) -> Self {
        self.ignore = Some(Ignore::User);
        self
    }

    /// Skip the row that this route parameter names, such as `user` in `/users/{user}`.
    #[must_use]
    pub fn ignore_route(mut self, parameter: impl Into<String>) -> Self {
        self.ignore = Some(Ignore::Route(parameter.into()));
        self
    }

    /// Find the skipped row by this column instead of `id`, such as `uuid` or `slug`.
    #[must_use]
    pub fn ignore_column(mut self, column: impl Into<String>) -> Self {
        self.ignore_column = column.into();
        self
    }

    pub(super) async fn check(&self, field: &Field<'_>) -> crate::Result<Option<Message>> {
        self.taken(field).await.map_err(|error| error.at(self.lookup.declared))
    }

    async fn taken(&self, field: &Field<'_>) -> crate::Result<Option<Message>> {
        let Some(value) = self.lookup.value(field) else {
            return Ok(None);
        };
        let ignored = match &self.ignore {
            None => None,
            Some(Ignore::Id(id)) => Some(Ignored::Value(id.clone())),
            Some(Ignore::User) => crate::auth::user_id(field.request("unique")?)
                .await?
                .map(|id| id_text(&id).map(Ignored::Text))
                .transpose()?,
            Some(Ignore::Route(parameter)) => {
                let id = field.request("unique")?.route(parameter).ok_or_else(|| {
                    crate::abort_with(
                        500,
                        format!("the `unique` rule ignores the route's `{parameter}` parameter, which it doesn't have"),
                    )
                })?;
                Some(Ignored::Text(id.to_owned()))
            }
        };

        let taken = self
            .lookup
            .find(value, ignored.map(|ignored| (self.ignore_column.as_str(), ignored)))
            .await?;

        Ok(taken.then(|| Message::rule("unique")))
    }
}

impl Exists {
    #[track_caller]
    pub(super) fn new<T: DeserializeOwned + Into<db::Value<'static>>>(table: String, column: String) -> Self {
        Self(Lookup::new::<T>(table, column))
    }

    pub(super) async fn check(&self, field: &Field<'_>) -> crate::Result<Option<Message>> {
        self.missing(field).await.map_err(|error| error.at(self.0.declared))
    }

    async fn missing(&self, field: &Field<'_>) -> crate::Result<Option<Message>> {
        let Some(value) = self.0.value(field) else {
            return Ok(None);
        };

        let found = self.0.find(value, None).await?;

        Ok((!found).then(|| Message::rule("exists")))
    }
}

impl Lookup {
    #[track_caller]
    fn new<T: DeserializeOwned + Into<db::Value<'static>>>(table: String, column: String) -> Self {
        Self {
            table,
            column,
            bind: |value| crate::http::typed::deserialize::<T>(value, &[]).ok().map(Into::into),
            declared: Location::caller(),
        }
    }

    fn value(&self, field: &Field<'_>) -> Option<db::Value<'static>> {
        field.value.and_then(self.bind)
    }

    /// Whether a row has the value, other than the one whose `column` holds the ignored ID. The
    /// comparison is null-safe, so a null ID skips no row and rows with a null key still count.
    async fn find(&self, value: db::Value<'static>, ignored: Option<(&str, Ignored)>) -> crate::Result<bool> {
        let ignore_column = ignored.as_ref().map(|(column, _)| *column);
        for identifier in [self.table.as_str(), &self.column].into_iter().chain(ignore_column) {
            if !is_identifier_path(identifier) {
                return Err(crate::abort_with(
                    500,
                    format!("`{identifier}` isn't a table or column name for a database validation rule"),
                ));
            }
        }

        let connection = db::default_connection()?;
        if !holds(connection.driver(), &value) {
            return Ok(false);
        }
        let mut template = String::from("SELECT 1 FROM {table} WHERE {column} = ?");
        let ignored = ignored
            .map(|(_, ignored)| match (ignored, connection.driver()) {
                (Ignored::Text(id), Driver::MySql | Driver::MariaDb) => {
                    ("CAST({ignore} AS CHAR)", db::Value::Text(Some(id.into())))
                }
                (Ignored::Text(id), _) => ("CAST({ignore} AS TEXT)", db::Value::Text(Some(id.into()))),
                (Ignored::Value(id), _) => ("{ignore}", id),
            })
            .filter(|(_, id)| holds(connection.driver(), id))
            .map(|(key, id)| {
                let (before, after) = match connection.driver() {
                    Driver::Postgres => (" AND ", " IS DISTINCT FROM ?"),
                    Driver::Sqlite => (" AND ", " IS NOT ?"),
                    Driver::MySql | Driver::MariaDb => (" AND NOT (", " <=> ?)"),
                };
                template.extend([before, key, after]);
                id
            });
        template.push_str(" LIMIT 1");

        let identifiers = [
            ("table", self.table.as_str()),
            ("column", &self.column),
            ("ignore", ignore_column.unwrap_or("id")),
        ];
        let mut query = prepare(&connection, &template, &identifiers).bind(value);
        if let Some(id) = ignored {
            query = query.bind(id);
        }

        Ok(query.select_one().await?.is_some())
    }
}

/// Whether the driver can bind the value. One it can't, such as an unsigned integer above
/// `i64::MAX` on PostgreSQL, isn't in any column, so the lookup skips the query instead of failing,
/// and an ignored ID it can't bind skips no row.
fn holds(driver: Driver, value: &db::Value<'_>) -> bool {
    match (value, driver) {
        (db::Value::UnsignedInteger(Some(value)), Driver::Postgres | Driver::Sqlite) => i64::try_from(*value).is_ok(),
        (db::Value::Text(Some(text)), Driver::Postgres) => !text.contains('\0'),
        _ => true,
    }
}

fn id_text(id: &Value) -> crate::Result<String> {
    match id {
        Value::String(id) => Ok(id.clone()),
        Value::Number(id) => Ok(id.to_string()),
        _ => Err(crate::abort_with(
            500,
            "the `unique` rule ignores the user's row by ID, so the ID must serialize as a number or string",
        )),
    }
}
