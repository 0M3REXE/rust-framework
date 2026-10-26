use serde::de::DeserializeOwned;
use serde_json::Value;

use super::Field;
use super::messages::Message;
use crate::db::template::{is_identifier_path, prepare};
use crate::db::{self, Driver};

/// Require that no row of a table has the submitted value in a column, such as an email address
/// that no other user has. Put it in [`Rule::Unique`](super::Rule::Unique).
///
/// [`new`](Self::new) takes the field's type. The rule decodes the submitted value into it and binds
/// it, so form text like `"42"` matches an integer column. A value that doesn't decode passes, and
/// the field's type reports it. The derive passes the field's type for you.
///
/// ```
/// use laravel::validation::{Rule, Rules, Unique};
///
/// let rules = Rules::new().field(
///     "email",
///     [Rule::Required, Rule::Unique(Unique::new::<String>("users", "email").ignore_user())],
/// );
/// ```
#[derive(Clone, Debug)]
pub struct Unique {
    lookup: Lookup,
    ignore: Option<Ignore>,
}

/// Require that a row of a table has the submitted value in a column, such as the ID of a category
/// that exists. Put it in [`Rule::Exists`](super::Rule::Exists).
///
/// [`new`](Self::new) takes the field's type, as for [`Unique`].
///
/// ```
/// use laravel::validation::{Exists, Rule, Rules};
///
/// let category = Exists::new::<i64>("categories", "id");
/// let rules = Rules::new().field("category_id", [Rule::Required, Rule::Exists(category)]);
/// ```
#[derive(Clone, Debug)]
pub struct Exists(Lookup);

#[derive(Clone, Debug)]
struct Lookup {
    table: String,
    column: String,
    bind: fn(&Value) -> Option<db::Value<'static>>,
}

/// The row a [`Unique`] rule skips, by its `id` column.
#[derive(Clone, Debug)]
enum Ignore {
    User,
    Route(String),
}

impl Unique {
    /// Check `column` of `table`. Either may be qualified, as in `"app.users"`.
    pub fn new<T>(table: impl Into<String>, column: impl Into<String>) -> Self
    where
        T: DeserializeOwned + Into<db::Value<'static>>,
    {
        Self {
            lookup: Lookup::new::<T>(table.into(), column.into()),
            ignore: None,
        }
    }

    /// Skip the logged-in user's row, whose `id` column holds their ID, so a user can keep their own
    /// email address. Guests skip no row.
    #[must_use]
    pub fn ignore_user(mut self) -> Self {
        self.ignore = Some(Ignore::User);
        self
    }

    /// Skip the row whose `id` column holds this route parameter, such as `user` in `/users/{user}`.
    #[must_use]
    pub fn ignore_route(mut self, parameter: impl Into<String>) -> Self {
        self.ignore = Some(Ignore::Route(parameter.into()));
        self
    }

    pub(super) async fn check(&self, field: &Field<'_>) -> crate::Result<Option<Message>> {
        let Some(value) = self.lookup.value(field) else {
            return Ok(None);
        };
        let ignored = match &self.ignore {
            None => None,
            Some(Ignore::User) => crate::auth::user_id(field.request("unique")?)
                .await?
                .map(|id| id_text(&id))
                .transpose()?,
            Some(Ignore::Route(parameter)) => {
                let id = field.request("unique")?.route(parameter).ok_or_else(|| {
                    crate::Error::msg(
                        500,
                        format!("the `unique` rule ignores the route's `{parameter}` parameter, which it doesn't have"),
                    )
                })?;
                Some(id.to_owned())
            }
        };

        let taken = self.lookup.find(value, ignored).await?;

        Ok(taken.then(|| Message::new("unique")))
    }
}

impl Exists {
    /// Check `column` of `table`. Either may be qualified, as in `"app.categories"`.
    pub fn new<T>(table: impl Into<String>, column: impl Into<String>) -> Self
    where
        T: DeserializeOwned + Into<db::Value<'static>>,
    {
        Self(Lookup::new::<T>(table.into(), column.into()))
    }

    pub(super) async fn check(&self, field: &Field<'_>) -> crate::Result<Option<Message>> {
        let Some(value) = self.0.value(field) else {
            return Ok(None);
        };

        let found = self.0.find(value, None).await?;

        Ok((!found).then(|| Message::new("exists")))
    }
}

impl Lookup {
    fn new<T: DeserializeOwned + Into<db::Value<'static>>>(table: String, column: String) -> Self {
        Self {
            table,
            column,
            bind: |value| crate::http::typed::deserialize::<T>(value, &[]).ok().map(Into::into),
        }
    }

    fn value(&self, field: &Field<'_>) -> Option<db::Value<'static>> {
        field.value.and_then(self.bind)
    }

    /// Whether a row has the value, other than the one whose `id` is `ignored`. Comparing the `id`
    /// as text lets one ID string match integer, UUID and text keys on every driver.
    async fn find(&self, value: db::Value<'static>, ignored: Option<String>) -> crate::Result<bool> {
        for identifier in [&self.table, &self.column] {
            if !is_identifier_path(identifier) {
                return Err(crate::Error::msg(
                    500,
                    format!("`{identifier}` isn't a table or column name for a database validation rule"),
                ));
            }
        }

        let connection = db::default_connection()?;
        let mut template = String::from("SELECT 1 FROM {table} WHERE {column} = ?");
        if ignored.is_some() {
            template.push_str(match connection.driver() {
                Driver::MySql => " AND CAST({id} AS CHAR) <> ?",
                Driver::Postgres | Driver::Sqlite => " AND CAST({id} AS TEXT) <> ?",
            });
        }
        template.push_str(" LIMIT 1");

        let identifiers = [("table", self.table.as_str()), ("column", &self.column), ("id", "id")];
        let mut query = prepare(&connection, &template, &identifiers).bind(value);
        if let Some(ignored) = ignored {
            query = query.bind(ignored);
        }

        Ok(query.select_one().await?.is_some())
    }
}

fn id_text(id: &Value) -> crate::Result<String> {
    match id {
        Value::String(id) => Ok(id.clone()),
        Value::Number(id) => Ok(id.to_string()),
        _ => Err(crate::Error::msg(
            500,
            "the `unique` rule ignores the user's row by ID, so the ID must serialize as a number or string",
        )),
    }
}
