//! Where feature values are kept: in memory, or in a database table. Values cross this boundary
//! as JSON text, keyed by feature name and scope.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use super::ScopeKey;
use crate::config::features::{Features as FeaturesConfig, Store as StoreKind};
#[cfg(feature = "database")]
use crate::db::{col, values};
use crate::error::Result;

pub(crate) enum Store {
    /// Per application, so tests never share values.
    Memory(Mutex<HashMap<(String, ScopeKey), String>>),
    #[cfg(feature = "database")]
    Database(Table),
}

/// The `features` table, on a connection or the default one.
#[cfg(feature = "database")]
pub(crate) struct Table {
    connection: Option<String>,
    name: String,
}

#[cfg(feature = "database")]
impl Table {
    fn rows(&self) -> crate::db::Builder {
        crate::db::table(self.name.as_str()).when_some(self.connection.clone(), crate::db::Builder::connection)
    }
}

impl Store {
    #[cfg_attr(
        feature = "database",
        expect(
            clippy::unnecessary_wraps,
            reason = "the `database` store fails without the `database` feature"
        )
    )]
    pub(super) fn new(config: &FeaturesConfig) -> Result<Self> {
        match config.store {
            StoreKind::Memory => Ok(Self::Memory(Mutex::default())),
            #[cfg(feature = "database")]
            StoreKind::Database => Ok(Self::Database(Table {
                connection: config.connection.clone(),
                name: config.table.clone(),
            })),
            #[cfg(not(feature = "database"))]
            StoreKind::Database => Err(anyhow::anyhow!(
                "the `database` feature store needs a database driver feature: `database-sqlite`, \
                 `database-postgres` or `database-mysql`"
            )
            .into()),
        }
    }

    /// The stored values of these features for these scopes, by name and scope. Pairs without one
    /// are left out.
    pub(super) async fn get_many(
        &self,
        features: &[&str],
        scopes: &[ScopeKey],
    ) -> Result<HashMap<(String, ScopeKey), String>> {
        match self {
            Self::Memory(rows) => {
                let rows = lock(rows);
                Ok(features
                    .iter()
                    .flat_map(|feature| scopes.iter().map(|scope| ((*feature).to_owned(), scope.clone())))
                    .filter_map(|key| {
                        let value = rows.get(&key)?.clone();
                        Some((key, value))
                    })
                    .collect())
            }
            #[cfg(feature = "database")]
            Self::Database(table) => {
                let scopes: Vec<&str> = scopes.iter().map(ScopeKey::as_str).collect();
                let rows: Vec<(String, String, String)> = table
                    .rows()
                    .filter(col("name").is_in(features) & col("scope").is_in(scopes))
                    .select(["name", "scope", "value"])
                    .get()
                    .await?;

                Ok(rows
                    .into_iter()
                    .map(|(name, scope, value)| ((name, ScopeKey(scope)), value))
                    .collect())
            }
        }
    }

    /// Store the value unless the scope has one. Returns the value it had, which wins.
    pub(super) async fn add(&self, feature: &str, scope: &ScopeKey, value: &str) -> Result<Option<String>> {
        match self {
            Self::Memory(rows) => {
                let mut rows = lock(rows);
                let key = (feature.to_owned(), scope.clone());
                if let Some(earlier) = rows.get(&key) {
                    return Ok(Some(earlier.clone()));
                }
                rows.insert(key, value.to_owned());

                Ok(None)
            }
            #[cfg(feature = "database")]
            Self::Database(table) => {
                // The row that won can be deleted before it's read, so try the insert again, a few times...
                for _ in 0..3 {
                    let now = crate::now().timestamp();
                    let row = values! { name: feature, scope: scope.as_str(), value: value, created_at: now, updated_at: now };
                    if table.rows().insert_or_ignore(row).await? > 0 {
                        return Ok(None);
                    }

                    let earlier: Option<String> = table
                        .rows()
                        .filter(col("name").eq(feature) & col("scope").eq(scope.as_str()))
                        .value("value")
                        .await?;
                    if earlier.is_some() {
                        return Ok(earlier);
                    }
                }

                Err(crate::abort_with(
                    500,
                    format!(
                        "can't store the `{feature}` feature's value for `{scope}`: another process keeps deleting it"
                    ),
                ))
            }
        }
    }

    /// Store the value, replacing any the scope had.
    pub(super) async fn set(&self, feature: &str, scope: &ScopeKey, value: &str) -> Result<()> {
        match self {
            Self::Memory(rows) => {
                lock(rows).insert((feature.to_owned(), scope.clone()), value.to_owned());
            }
            #[cfg(feature = "database")]
            Self::Database(table) => {
                let now = crate::now().timestamp();
                let row =
                    values! { name: feature, scope: scope.as_str(), value: value, created_at: now, updated_at: now };
                table
                    .rows()
                    .upsert([row], ["name", "scope"], ["value", "updated_at"])
                    .await?;
            }
        }

        Ok(())
    }

    /// Replace the value of every scope that has one.
    pub(super) async fn update_all(&self, feature: &str, value: &str) -> Result<()> {
        match self {
            Self::Memory(rows) => {
                for ((name, _), stored) in lock(rows).iter_mut() {
                    if name == feature {
                        value.clone_into(stored);
                    }
                }
            }
            #[cfg(feature = "database")]
            Self::Database(table) => {
                table
                    .rows()
                    .filter(col("name").eq(feature))
                    .update(values! { value: value, updated_at: crate::now().timestamp() })
                    .await?;
            }
        }

        Ok(())
    }

    pub(super) async fn forget(&self, feature: &str, scope: &ScopeKey) -> Result<()> {
        match self {
            Self::Memory(rows) => {
                lock(rows).remove(&(feature.to_owned(), scope.clone()));
            }
            #[cfg(feature = "database")]
            Self::Database(table) => {
                table
                    .rows()
                    .filter(col("name").eq(feature) & col("scope").eq(scope.as_str()))
                    .delete()
                    .await?;
            }
        }

        Ok(())
    }

    /// Delete every stored value of these features.
    pub(super) async fn purge(&self, features: &[String]) -> Result<()> {
        match self {
            Self::Memory(rows) => lock(rows).retain(|(name, _), _| !features.contains(name)),
            #[cfg(feature = "database")]
            Self::Database(table) => {
                if !features.is_empty() {
                    table.rows().filter(col("name").is_in(features)).delete().await?;
                }
            }
        }

        Ok(())
    }

    /// The names of the features with a stored value, sorted.
    pub(super) async fn stored_names(&self) -> Result<Vec<String>> {
        let mut names: Vec<String> = match self {
            Self::Memory(rows) => lock(rows).keys().map(|(name, _)| name.clone()).collect(),
            #[cfg(feature = "database")]
            Self::Database(table) => table.rows().distinct().pluck("name").await?,
        };
        names.sort_unstable();
        names.dedup();

        Ok(names)
    }
}

fn lock<T>(rows: &Mutex<T>) -> MutexGuard<'_, T> {
    rows.lock().unwrap_or_else(PoisonError::into_inner)
}
