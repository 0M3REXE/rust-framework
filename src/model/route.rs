//! Route model binding: a handler argument of a model type.

use axum::http::request::Parts;

use super::query::__query;
use super::{Column, Model};
use crate::Result;
use crate::db::{Builder, IntoExpr, col};
use crate::routing::RouteModel;

#[doc(hidden)]
pub fn __find_by_route_key<M: Model>(key: impl IntoExpr) -> impl Future<Output = Result<Option<M>>> + Send {
    __route_key_query::<M>(key).first()
}

/// The model's key and key column, which route model binding records for rules that read the
/// route without naming the model's type.
#[doc(hidden)]
pub fn __bound_key<M: Model>(model: &M) -> crate::routing::__BoundKey {
    crate::routing::__BoundKey {
        column: M::META.key.name(),
        value: M::META.key.get(model).clone().into_expr(),
    }
}

/// A query of the `M` whose route key is `key`.
#[doc(hidden)]
pub fn __route_key_query<M: Model>(key: impl IntoExpr) -> Builder<M> {
    let route_key = col(format!("{}.{}", M::META.table, M::META.route_key));
    __query::<M>().filter(route_key.eq(key))
}

/// `query` narrowed to the rows whose `foreign` column holds the `owner` key of the `P` that one
/// of the route's `parents` parameters names. It's `query` when none names a `P`.
#[doc(hidden)]
pub async fn __owned_by<M, P, K>(
    query: Builder<M>,
    foreign: &'static str,
    owner: Column<P, K>,
    parents: &[(String, String)],
) -> Result<Builder<M>>
where
    M: Model,
    P: Model + RouteModel,
    K: IntoExpr + Clone,
{
    let Some(parent) = crate::routing::find_parent_model::<P>(parents).await? else {
        return Ok(query);
    };
    let foreign = col(format!("{}.{}", M::META.table, foreign));

    Ok(query.filter(foreign.eq(owner.get(&parent).clone())))
}

#[doc(hidden)]
pub async fn __bind<M: RouteModel>(parts: &Parts) -> Result<M> {
    crate::routing::find_model(parts, M::PARAMETER).await
}
