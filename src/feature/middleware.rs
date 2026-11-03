use std::future::Future;

use super::{Feature, Features, HasFeatures};
use crate::auth::Authenticatable;
use crate::error::Result;
use crate::http::{Middleware, Next, Request, Response};

/// Route middleware that responds `400 Bad Request` unless the feature is active. A user's
/// feature is checked for the request's user, and is inactive for guests unless it takes
/// `Option<&User>`. Stack it to require several features:
///
/// ```no_run,standalone_crate
/// # use laravel::routing::Router;
/// # use laravel::feature::flag;
/// # #[flag] fn new_api() -> bool { true }
/// # async fn index() {}
/// use laravel::feature::EnsureFeatureIsActive;
///
/// fn api(route: &mut Router) {
///     route.get("/api/servers", index).middleware(EnsureFeatureIsActive::new(new_api));
/// }
/// ```
///
/// It can't find another scope, such as a team, in the request. For one, write a middleware that
/// finds the scope and calls `scope.features().active(..)`:
///
/// ```compile_fail,E0277
/// # use laravel::feature::{flag, EnsureFeatureIsActive, HasFeatures, ScopeKey};
/// # pub struct Team;
/// # impl HasFeatures for Team {
/// #     fn feature_key(&self) -> ScopeKey { ScopeKey::new("Team", 1) }
/// # }
/// # async fn index() {}
/// #[flag]
/// fn billing_v2(_team: &Team) -> bool { true }
///
/// fn billing(route: &mut laravel::routing::Router) {
///     route.get("/billing", index).middleware(EnsureFeatureIsActive::new(billing_v2));
/// }
/// ```
#[derive(Debug, Clone, Copy)]
pub struct EnsureFeatureIsActive<F>(F);

impl<F> EnsureFeatureIsActive<F>
where
    F: Feature,
    F::Scope: __RequestScope,
{
    /// Require the feature.
    #[must_use]
    pub fn new(feature: F) -> Self {
        Self(feature)
    }
}

impl<F> Middleware for EnsureFeatureIsActive<F>
where
    F: Feature,
    F::Scope: __RequestScope,
{
    async fn handle(&self, request: Request, next: Next) -> Result<Response> {
        let scope = F::Scope::of(&request).await?;
        if (Features { scope: scope.as_ref() }).active(self.0).await? {
            return Ok(next.run(request).await);
        }

        Err(if crate::config().app.debug {
            crate::abort_with(400, format!("The `{}` feature isn't active.", F::NAME))
        } else {
            crate::abort(400)
        })
    }
}

/// A scope that [`EnsureFeatureIsActive`] finds in the request: the request's user, or `()` for an
/// application-wide feature.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`EnsureFeatureIsActive` can't find a `{Self}` in the request",
    label = "this flag is checked for a `{Self}`",
    note = "write your own `#[middleware]` that finds the `{Self}` and calls `scope.features().active(..)`"
)]
pub trait __RequestScope: HasFeatures {
    /// `None` is a guest.
    fn of(request: &Request) -> impl Future<Output = Result<Option<Self>>> + Send;
}

impl __RequestScope for () {
    async fn of(_request: &Request) -> Result<Option<Self>> {
        Ok(Some(()))
    }
}

#[diagnostic::do_not_recommend]
impl<U: Authenticatable> __RequestScope for U {
    async fn of(request: &Request) -> Result<Option<Self>> {
        request.user::<U>().await
    }
}
