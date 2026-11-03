//! Queries that return models: the terminal methods of `Builder<M>`.

use std::panic::Location;
use std::sync::Arc;

use futures_util::stream::BoxStream;

use super::relation::{Loader, load_all};
use super::{Model, ModelNotFound};
use crate::Result;
use crate::db::{Builder, Condition, IntoExpr};
use crate::db::{On, Source};

#[doc(hidden)]
pub fn __query<M: Model>() -> Builder<M> {
    Builder::new(on::<M>(), Source::from(M::META.table))
}

/// The connection that queries of `M` run on.
pub(crate) fn on<M: Model>() -> On {
    match M::META.connection {
        Some(name) => On::Named(name.to_owned()),
        None => On::Default,
    }
}

/// `models` with the relations of `loaders` loaded.
async fn loaded<M>(
    loaders: Vec<Arc<dyn Loader<M>>>,
    mut models: Vec<M>,
    location: &'static Location<'static>,
) -> Result<Vec<M>> {
    load_all(&loaders, &mut models, location).await?;
    Ok(models)
}

/// The condition that matches the row with `key`.
pub(crate) fn key_is<M: Model>(key: impl IntoExpr) -> Condition {
    M::META.key.expr().eq(key)
}

/// Methods that map rows into the query's model.
impl<M: Model> Builder<M> {
    /// Run the query and return every matching model.
    ///
    /// ```no_run
    /// # use laravel::model::model;
    /// # #[model] #[derive(Clone)] pub struct User { pub id: i64, pub votes: i64 }
    /// # async fn example() -> laravel::Result<()> {
    /// let users: Vec<User> = User::query().filter(User::votes.gt(100)).get().await?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    /// Fails when the connection can't be resolved, or on query or mapping errors.
    #[track_caller]
    pub fn get(&self) -> impl Future<Output = Result<Vec<M>>> + Send + use<M> {
        let location = self.call_site();
        let loaders = self.eager.clone();
        let rows = self.selecting_keys().get::<M>();
        async move { loaded(loaders, rows.await?, location).await }
    }

    /// The first matching model, or `None` when no row matches.
    ///
    /// # Errors
    /// Fails when the connection can't be resolved, or on query or mapping errors.
    #[track_caller]
    pub fn first(&self) -> impl Future<Output = Result<Option<M>>> + Send + use<M> {
        let location = self.call_site();
        let loaders = self.eager.clone();
        let row = self.selecting_keys().first::<M>();
        async move {
            let mut model = row.await?;
            load_all(&loaders, model.as_mut_slice(), location).await?;
            Ok(model)
        }
    }

    /// The model whose key is `key`, or `None`.
    ///
    /// ```no_run
    /// # use laravel::model::model;
    /// # #[model] #[derive(Clone)] pub struct User { pub id: i64 }
    /// # async fn example() -> laravel::Result<()> {
    /// let user: Option<User> = User::query().find(42).await?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    /// Fails when the connection can't be resolved, or on query or mapping errors.
    #[track_caller]
    pub fn find(&self, key: M::Key) -> impl Future<Output = Result<Option<M>>> + Send + use<M> {
        self.clone().filter(key_is::<M>(key)).first()
    }

    /// The model whose key is `key`.
    ///
    /// # Errors
    /// Fails with [`ModelNotFound`], a 404, when no row has the key. Also fails when the
    /// connection can't be resolved, or on query or mapping errors.
    #[track_caller]
    pub fn find_or_fail(&self, key: M::Key) -> impl Future<Output = Result<M>> + Send + use<M> {
        let location = Location::caller();
        let missing = ModelNotFound::new::<M>(&key);
        let found = self.find(key);
        async move { found.await?.ok_or_else(|| crate::Error::from(missing).at(location)) }
    }

    /// The models whose keys are in `keys`, in the order the database returns them.
    ///
    /// # Errors
    /// Fails when the connection can't be resolved, or on query or mapping errors.
    #[track_caller]
    pub fn find_many<K: IntoIterator<Item = M::Key>>(
        &self,
        keys: K,
    ) -> impl Future<Output = Result<Vec<M>>> + Send + use<M, K> {
        let keys: Vec<_> = keys.into_iter().map(IntoExpr::into_expr).collect();
        self.clone().filter(M::META.key.expr().is_in(keys)).get()
    }

    /// The only matching model.
    ///
    /// # Errors
    /// Fails with [`RecordNotFound`](crate::db::RecordNotFound), a 404, when no row matches, and
    /// with [`MultipleRecordsFound`](crate::db::MultipleRecordsFound), a 500, when several rows
    /// match. Also fails when the connection can't be resolved, or on query or mapping errors.
    #[track_caller]
    pub fn sole(&self) -> impl Future<Output = Result<M>> + Send + use<M> {
        let location = self.call_site();
        let loaders = self.eager.clone();
        let row = self.selecting_keys().sole::<M>();
        async move {
            let mut model = row.await?;
            load_all(&loaders, std::slice::from_mut(&mut model), location).await?;
            Ok(model)
        }
    }

    /// The query without its relations, selecting the columns their loaders match by.
    fn selecting_keys(&self) -> Builder {
        let mut query = self.retyped::<()>();
        for loader in &self.eager {
            query.select.select_missing(loader.parent_column());
        }
        query
    }

    /// Stream the matching models from one query, without loading them all.
    #[track_caller]
    pub fn cursor(&self) -> BoxStream<'static, Result<M>> {
        self.retyped::<()>().cursor::<M>()
    }

    /// Stream pages of `size` models, fetched with a limit and an offset. The query needs an
    /// `order_by`, as [`Builder::chunk`] does.
    ///
    /// # Errors
    /// Fails as [`Builder::chunk`] does.
    #[track_caller]
    pub fn chunk(&self, size: u64) -> BoxStream<'static, Result<Vec<M>>> {
        self.retyped::<()>().chunk::<M>(size)
    }

    /// Stream pages of `size` models ordered by their integer key, each page starting after the
    /// last key of the previous page, so pages stay correct when the loop body updates or deletes
    /// rows. This replaces the query's ordering.
    ///
    /// ```no_run
    /// # use laravel::model::model;
    /// # #[model] #[derive(Clone)] pub struct User { pub id: i64, pub active: bool }
    /// # async fn example() -> laravel::Result<()> {
    /// use laravel::stream::TryStreamExt;
    ///
    /// let mut pages = User::query().filter(User::active.eq(false)).chunk_by_id(100);
    /// while let Some(users) = pages.try_next().await? {
    ///     for user in users {
    ///         user.delete().await?;
    ///     }
    /// }
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    /// Fails as [`Builder::chunk_by_id`] does, and when the key isn't an integer.
    #[track_caller]
    pub fn chunk_by_id(&self, size: u64) -> BoxStream<'static, Result<Vec<M>>> {
        self.retyped::<()>().chunk_by_id::<M>(size, M::META.key.expr())
    }

    /// Stream models one at a time, fetched in pages of `size` like [`Self::chunk_by_id`].
    ///
    /// # Errors
    /// Fails as [`Self::chunk_by_id`] does.
    #[track_caller]
    pub fn lazy_by_id(&self, size: u64) -> BoxStream<'static, Result<M>> {
        self.retyped::<()>().lazy_by_id::<M>(size, M::META.key.expr())
    }
}
