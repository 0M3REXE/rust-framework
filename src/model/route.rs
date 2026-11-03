//! Route model binding: a handler argument of a model type.

use axum::http::request::Parts;

use super::Model;
use super::query::__query;
use crate::Result;
use crate::db::{IntoExpr, col};
use crate::routing::RouteModel;

#[doc(hidden)]
pub fn __find_by_route_key<M: Model>(key: impl IntoExpr) -> impl Future<Output = Result<Option<M>>> + Send {
    let route_key = col(format!("{}.{}", M::META.table, M::META.route_key));
    __query::<M>().filter(route_key.eq(key)).first()
}

#[doc(hidden)]
pub async fn __bind<M: RouteModel>(parts: &Parts) -> Result<M> {
    crate::routing::find_model(parts, M::PARAMETER).await
}
