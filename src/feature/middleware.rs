use std::fmt;
use std::future::Future;
use std::marker::PhantomData;
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::{Map, Value as Json};

use super::{Feature, Features, HasFeatures, check, registered};
use crate::auth::Authenticatable;
use crate::context::Context;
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

/// Middleware that shares the request's user's features with templates, for the `feature(name)`
/// template function. Add it to the `web` group:
///
/// ```no_run
/// # #[derive(Clone, laravel::auth::Authenticatable)]
/// # pub struct User { id: i64, password: Option<laravel::hash::PasswordHash>, remember_token: Option<String> }
/// use laravel::feature::ShareFeatures;
///
/// laravel::Application::configure().with_middleware(|middleware, _| {
///     middleware.web(|web| {
///         web.append(ShareFeatures::<User>::new());
///     });
/// });
/// ```
///
/// ```jinja
/// {% if feature("new_api") %}
///     <a href="/api/docs">Try the new API</a>
/// {% endif %}
/// {% if feature("purchase-button") == "tart-orange" %} ... {% endif %}
/// ```
///
/// It loads every feature whose scope is `U`, for the user or as a guest, and every
/// application-wide feature, with one store query. `feature(name)` returns the value, as
/// [`Features::all`] lists it: `false` when inactive, or the JSON of a rich value. A name the
/// application doesn't define fails the render.
pub struct ShareFeatures<U>(PhantomData<fn() -> U>);

impl<U: Authenticatable> ShareFeatures<U> {
    /// Share the features of `U` users.
    #[must_use]
    pub fn new() -> Self {
        Self(PhantomData)
    }
}

impl<U: Authenticatable> Default for ShareFeatures<U> {
    fn default() -> Self {
        Self::new()
    }
}

impl<U> fmt::Debug for ShareFeatures<U> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ShareFeatures<{}>", std::any::type_name::<U>())
    }
}

impl<U: Authenticatable> Middleware for ShareFeatures<U> {
    async fn handle(&self, request: Request, next: Next) -> Result<Response> {
        let user = request.user::<U>().await?;
        let features = check::values(registered(user.as_ref()).chain(registered(Some(&())))).await?;
        Context::expect("laravel::feature::ShareFeatures")
            .shared_features()
            .publish(features);

        Ok(next.run(request).await)
    }
}

/// The features [`ShareFeatures`] shared with one context's templates.
#[derive(Debug, Default)]
pub(crate) struct Shared(Mutex<Option<Arc<Map<String, Json>>>>);

impl Shared {
    fn publish(&self, features: Map<String, Json>) {
        let earlier = self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .replace(Arc::new(features));
        drop(earlier);
    }

    #[cfg(feature = "minijinja")]
    fn get(&self) -> Option<Arc<Map<String, Json>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

/// The value [`ShareFeatures`] shared for the feature with this stored name, for the
/// `feature(name)` template function.
#[cfg(feature = "minijinja")]
pub(crate) fn shared(name: &str) -> std::result::Result<Json, String> {
    let features = Context::current()
        .and_then(|context| context.shared_features().get())
        .ok_or_else(|| {
            "`feature()` reads the features `ShareFeatures` shares: add `ShareFeatures::<User>::new()` to the `web` group"
                .to_owned()
        })?;
    if let Some(value) = features.get(name) {
        return Ok(value.clone());
    }

    Err(if super::find(name).is_some() {
        format!(
            "the `{name}` flag isn't shared, since `ShareFeatures` shares the user's flags and application-wide ones"
        )
    } else if let Some(similar) = super::any::similar(name) {
        format!("unknown flag `{name}`, did you mean `{similar}`?")
    } else {
        format!("unknown flag `{name}`")
    })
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
