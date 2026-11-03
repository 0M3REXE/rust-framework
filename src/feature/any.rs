use std::any::TypeId;
use std::fmt;

use serde_json::Value as Json;

use super::{__Activate, __ActivateWith, __Flag, __For, __Global, __Registration, HasFeatures, erase};
use crate::error::Result;

/// A flag found by its stored name when the application runs, for admin pages and APIs that
/// receive a name. Every method that takes a `#[flag]` takes an `AnyFlag` too:
///
/// ```no_run
/// # #[derive(Clone, laravel::auth::Authenticatable)]
/// # pub struct User { id: i64, password: Option<laravel::hash::PasswordHash>, remember_token: Option<String> }
/// use laravel::OrAbort;
/// use laravel::feature::{self, HasFeatures};
///
/// # async fn example(user: User, name: &str, value: Option<serde_json::Value>) -> laravel::Result<()> {
/// let flag = feature::find(name).or_abort(404)?;
///
/// match value {
///     Some(value) => user.features().activate_with(flag, value).await?,
///     None => user.features().deactivate(flag).await?,
/// }
/// # Ok(()) }
/// ```
///
/// With an `AnyFlag`, `value` returns the flag's JSON, which is `false` when inactive, and
/// `activate_with` takes JSON, which must fit the flag's value type. The checks a `#[flag]` gets
/// when it compiles happen when the method runs, and fail it:
///
/// - JSON that doesn't fit the value type is a `422` naming the flag, and nothing is stored.
/// - A flag of another scope type, such as a team flag on `user.features()`, is a `500`.
/// - `activate` on a rich flag, and `activate_with` on a `bool` flag, are a `500`.
#[derive(Clone, Copy)]
pub struct AnyFlag(&'static __Registration);

impl AnyFlag {
    /// The stored name, such as `purchase-button`.
    #[must_use]
    pub fn name(self) -> &'static str {
        self.0.name
    }

    /// Whether the flag has a rich value, `Option<T>`, which `activate_with` stores. A flag
    /// that isn't rich is a `bool`, which `activate` stores.
    #[must_use]
    pub fn is_rich(self) -> bool {
        self.0.rich
    }

    /// Whether the flag is checked for the scope type `S`, such as `User`. Application-wide flags
    /// are for `()`.
    ///
    /// ```no_run
    /// # #[derive(Clone, laravel::auth::Authenticatable)]
    /// # pub struct User { id: i64, password: Option<laravel::hash::PasswordHash>, remember_token: Option<String> }
    /// use laravel::feature;
    ///
    /// let user_flags: Vec<&str> = feature::defined()
    ///     .filter(|flag| flag.is_for::<User>())
    ///     .map(|flag| flag.name())
    ///     .collect();
    /// ```
    #[must_use]
    pub fn is_for<S: HasFeatures>(self) -> bool {
        (self.0.scope)() == TypeId::of::<S>()
    }

    fn expect_scope<S: HasFeatures>(self) -> Result<()> {
        if self.is_for::<S>() {
            return Ok(());
        }

        Err(crate::abort_with(
            500,
            format!(
                "the `{}` flag is checked for `{}`, not `{}`",
                self.name(),
                (self.0.scope_name)(),
                std::any::type_name::<S>()
            ),
        ))
    }
}

impl fmt::Debug for AnyFlag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("AnyFlag").field(&self.name()).finish()
    }
}

/// The flag with this stored name, or `None` when the application doesn't define one.
///
/// ```no_run
/// use laravel::feature;
///
/// # async fn example() -> laravel::Result<()> {
/// if let Some(flag) = feature::find("maintenance_banner") {
///     feature::deactivate(flag).await?;
/// }
/// # Ok(()) }
/// ```
#[must_use]
pub fn find(name: &str) -> Option<AnyFlag> {
    inventory::iter::<__Registration>
        .into_iter()
        .find(|flag| flag.name == name)
        .map(AnyFlag)
}

/// The defined name that differs from `name` only by `-` and `_`, such as `holiday_banner` for
/// `holiday-banner`, for errors about an unknown name.
pub(super) fn similar(name: &str) -> Option<&'static str> {
    let unify = |name: &str| name.replace('-', "_");
    let wanted = unify(name);

    defined()
        .map(AnyFlag::name)
        .find(|defined| *defined != name && unify(defined) == wanted)
}

/// Every flag the application defines, sorted by stored name.
pub fn defined() -> impl Iterator<Item = AnyFlag> {
    let mut flags: Vec<AnyFlag> = inventory::iter::<__Registration>.into_iter().map(AnyFlag).collect();
    flags.sort_unstable_by_key(|flag| flag.name());

    flags.into_iter()
}

impl __Flag for AnyFlag {
    type Value = Json;

    fn __is_active(value: &Json) -> bool {
        *value != Json::Bool(false)
    }

    fn __inactive() -> Json {
        Json::Bool(false)
    }

    async fn __write_everyone(self, value: Option<Json>) -> Result<()> {
        (self.0.write_everyone)(value).await
    }
}

impl<S: HasFeatures> __For<S> for AnyFlag {
    async fn __value(self, scope: Option<&S>) -> Result<Json> {
        self.expect_scope::<S>()?;

        (self.0.value)(erase(scope)).await
    }

    async fn __write(self, scope: Option<&S>, value: Option<Json>) -> Result<()> {
        self.expect_scope::<S>()?;

        (self.0.write)(erase(scope), value).await
    }
}

impl __Activate for AnyFlag {
    fn __active(self) -> Result<Json> {
        if self.is_rich() {
            return Err(crate::abort_with(
                500,
                format!(
                    "the `{}` flag has a rich value, so it activates with `activate_with`",
                    self.name()
                ),
            ));
        }

        Ok(Json::Bool(true))
    }
}

impl __ActivateWith<Json> for AnyFlag {
    fn __with(self, value: Json) -> Result<Json> {
        if !self.is_rich() {
            return Err(crate::abort_with(
                500,
                format!(
                    "the `{}` flag is a `bool`, so it activates with `activate`",
                    self.name()
                ),
            ));
        }
        if value == Json::Bool(false) {
            return Err(crate::abort_with(
                422,
                format!(
                    "The `{}` flag's value can't be `false`. Deactivate it instead.",
                    self.name()
                ),
            ));
        }

        Ok(value)
    }
}

impl __Global for AnyFlag {
    type Scope = ();
}
