use std::any::type_name;
use std::future::Future;
use std::ops::{Deref, DerefMut};

use axum::extract::FromRequestParts;
use http::request::Parts;
use serde::de::DeserializeOwned;

use super::params::{params_of, parse};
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
    let params = params_of(parts).ok_or_else(|| {
        crate::abort_with(
            500,
            format!("can't find a `{}`: no route has matched", type_name::<T>()),
        )
    })?;
    let Some((name, value)) = params.iter().find(|(key, _)| key == name).cloned() else {
        return Err(crate::abort_with(
            500,
            format!(
                "can't find a `{}`: the route has no `{name}` parameter; to find it by another parameter, \
                 call `request.model(\"...\")`",
                type_name::<T>()
            ),
        ));
    };

    let found = crate::once_for((name, value), |(name, value)| async move {
        let key: T::Key = parse(&[(name.clone(), value)], |error| {
            format!(
                "the `{name}` route parameter doesn't fit `{}`: {error}",
                type_name::<T::Key>()
            )
        })?;

        T::find(key).await
    })
    .await?;

    found.or_abort(404)
}
