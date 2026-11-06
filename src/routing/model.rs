use std::any::type_name;
use std::future::Future;
use std::ops::{Deref, DerefMut};

use axum::extract::FromRequestParts;
use http::request::Parts;
use serde::de::DeserializeOwned;

use super::CurrentRoute;
use super::params::parse;
use crate::OrAbort;
use crate::error::{Error, Result};

/// A record that a route parameter names, such as the post in `/posts/{post}`.
///
/// Implement it to take the record as a handler argument with [`Bound`], or to find it with
/// [`Request::model`](crate::http::Request::model):
///
/// ```no_run
/// # #[derive(Clone)] pub struct Post { pub id: i64, pub title: String }
/// # pub struct Posts;
/// # impl Posts { async fn find(&self, id: i64) -> laravel::Result<Option<Post>> { Ok(None) } }
/// use laravel::routing::{Bound, RouteModel};
///
/// impl RouteModel for Post {
///     const PARAMETER: &'static str = "post";
///     type Key = i64;
///
///     async fn find(id: i64) -> laravel::Result<Option<Self>> {
///         laravel::resolve::<Posts>().await?.find(id).await
///     }
/// }
///
/// // GET /posts/{post}
/// pub async fn show(Bound(post): Bound<Post>) -> String {
///     post.title
/// }
/// ```
///
/// A request finds each record once. [`Bound`], `Request::model`, and a form type's
/// [`authorize`](crate::validation::ValidatesRequest::authorize) share the record that the first
/// of them finds.
pub trait RouteModel: Clone + Send + Sync + 'static {
    /// The route parameter that [`Bound`] finds the record by, such as `"post"` for
    /// `/posts/{post}`.
    const PARAMETER: &'static str;

    /// The type of the parameter's value, such as `i64` or `String`.
    type Key: DeserializeOwned + Send + 'static;

    /// The record with this key, or `None` when there's none.
    ///
    /// # Errors
    ///
    /// Fails when the record can't be looked up, such as when the database is down.
    fn find(key: Self::Key) -> impl Future<Output = Result<Option<Self>>> + Send;

    /// The record with this key among those that the route's earlier parameters, `parents`, own.
    /// `#[model]` narrows it by the model's `#[belongs_to]` relations.
    #[doc(hidden)]
    fn __find_in_route(
        key: Self::Key,
        _parents: &[(String, String)],
    ) -> impl Future<Output = Result<Option<Self>>> + Send {
        Self::find(key)
    }

    /// The record's key and the column that holds it, for rules that read a route parameter
    /// without naming the record's type. `#[model]` returns the model's key.
    #[cfg(feature = "database")]
    #[doc(hidden)]
    fn __key(&self) -> Option<BoundKey> {
        None
    }
}

/// The key of a record that a route parameter named in this request, and the column that holds it.
#[cfg(feature = "database")]
#[doc(hidden)]
#[derive(Clone, Debug)]
pub struct BoundKey {
    pub column: &'static str,
    pub value: crate::db::Expr,
}

/// The keys of the records that this request's route parameters named, by parameter.
#[cfg(feature = "database")]
type BoundKeys = std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, BoundKey>>>;

#[cfg(feature = "database")]
async fn bound_keys() -> BoundKeys {
    crate::once(|| async { BoundKeys::default() }).await
}

/// The key of the record that the route parameter `name` named, when something in this request,
/// such as a handler argument, found the record.
#[cfg(feature = "database")]
pub(crate) async fn bound_key(name: &str) -> Option<BoundKey> {
    let keys = bound_keys().await;
    let keys = keys.lock().unwrap_or_else(std::sync::PoisonError::into_inner);

    keys.get(name).cloned()
}

/// The record that the route's [`RouteModel::PARAMETER`] names, as a handler argument. It derefs
/// to the record.
///
/// A key that doesn't parse, such as `/posts/omega` for an `i64` key, and a key that names no
/// record are both a `404`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Bound<T>(pub T);

impl<T: RouteModel, S: Send + Sync> FromRequestParts<S> for Bound<T> {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self> {
        find(parts, T::PARAMETER).await.map(Self)
    }
}

impl<T> Deref for Bound<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.0
    }
}

impl<T> DerefMut for Bound<T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.0
    }
}

/// The `T` that the route parameter `name` holds the key of, found once per request.
pub(crate) async fn find<T: RouteModel>(parts: &Parts, name: &str) -> Result<T> {
    let route = parts.extensions.get::<CurrentRoute>().ok_or_else(|| {
        crate::abort_with(
            500,
            format!("can't find a `{}`: no route has matched", type_name::<T>()),
        )
    })?;
    let params = route.params();
    let Some(index) = params.iter().position(|(key, _)| key == name) else {
        return Err(crate::abort_with(
            500,
            format!(
                "can't find a `{}`: the route has no `{name}` parameter; to find it by another parameter, \
                 call `request.model(\"...\")`",
                type_name::<T>()
            ),
        ));
    };
    let parents = if route.scopes_bindings() { &params[..index] } else { &[] };

    find_at(&params[index], parents).await
}

/// The `P` that one of `parents` names by its [`RouteModel::PARAMETER`], or `None` when none does.
///
/// It's boxed because the parent may be scoped by its own parents, which can be models of the
/// child's type.
#[cfg(feature = "database")]
pub(crate) fn find_parent<P: RouteModel>(
    parents: &[(String, String)],
) -> futures_util::future::BoxFuture<'_, Result<Option<P>>> {
    Box::pin(async move {
        let Some(index) = parents.iter().position(|(name, _)| name == P::PARAMETER) else {
            return Ok(None);
        };

        find_at(&parents[index], &parents[..index]).await.map(Some)
    })
}

/// The `T` that `param` holds the key of, among the records that `parents`, the parameters before
/// it, own.
async fn find_at<T: RouteModel>(param: &(String, String), parents: &[(String, String)]) -> Result<T> {
    let (name, value) = param.clone();
    let found = crate::once_for((name, value, parents.to_vec()), |(name, value, parents)| async move {
        let key: T::Key = parse(&[(name.clone(), value)], |error| {
            format!(
                "the `{name}` route parameter doesn't fit `{}`: {error}",
                type_name::<T::Key>()
            )
        })?;

        T::__find_in_route(key, &parents).await
    })
    .await?;
    let found = found.or_abort(404)?;

    #[cfg(feature = "database")]
    if let Some(key) = found.__key() {
        let keys = bound_keys().await;
        keys.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(param.0.clone(), key);
    }

    Ok(found)
}
