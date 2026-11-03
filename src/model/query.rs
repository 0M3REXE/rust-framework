//! Queries that return models: the terminal methods of `Builder<M>`.

use std::panic::Location;
use std::sync::Arc;

use futures_util::TryStreamExt;
use futures_util::future::BoxFuture;
use futures_util::stream::BoxStream;

use super::relation::{Loader, load_all};
use super::{Column, Model, ModelNotFound};
use crate::Result;
use crate::db::{Builder, Condition, Decode, IntoExpr, col};
use crate::db::{On, ScopeClauses, Source};

/// A query of `M` with its global scope.
#[doc(hidden)]
pub fn __query<M: Model>() -> Builder<M> {
    let mut query = M::global_scope(unscoped::<M>());
    let select = &query.select;
    assert!(
        select.columns.is_empty()
            && !select.distinct
            && select.group_by.is_empty()
            && select.having.is_empty()
            && select.limit.is_none()
            && select.offset.is_none()
            && select.unions.is_empty()
            && select.lock.is_none()
            && query.eager.is_empty(),
        "`{}`'s global scope may add only filters, joins, and orderings",
        M::META.name,
    );
    query.global_scope = Some(ScopeClauses {
        filter: select.filter.len(),
        joins: select.joins.len(),
        order_by: select.order_by.len(),
    });

    query
}

/// A query of `M` without its global scope, for writes by key and for reading a row back.
pub(crate) fn unscoped<M: Model>() -> Builder<M> {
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
    /// The query without the clauses that the model's [global scope](super::Hooks::global_scope) added.
    ///
    /// ```no_run
    /// # use laravel::model::model;
    /// # #[model] #[derive(Clone)] pub struct Document { pub id: i64 }
    /// # async fn example() -> laravel::Result<()> {
    /// let every_team: Vec<Document> = Document::query().without_global_scope().get().await?;
    /// # Ok(()) }
    /// ```
    pub fn without_global_scope(mut self) -> Self {
        if let Some(scope) = self.global_scope.take() {
            self.select.filter.drain(..scope.filter);
            self.select.joins.drain(..scope.joins);
            self.select.order_by.drain(..scope.order_by);
        }
        self
    }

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
        let rows = self.model_rows().get::<M>();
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
        let row = self.model_rows().first::<M>();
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

    /// One column of every matching row, as the column's type. An `Option` column returns a `None`
    /// for each NULL.
    ///
    /// ```no_run
    /// # use laravel::model::model;
    /// # #[model] #[derive(Clone)] pub struct Post { pub id: i64, pub slug: String, pub featured: bool }
    /// # async fn example() -> laravel::Result<()> {
    /// let slugs = Post::query().filter(Post::featured.eq(true)).pluck(Post::slug).await?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    /// Fails when the connection can't be resolved, or on query or decoding errors.
    #[track_caller]
    pub fn pluck<T: Decode + Send + 'static>(&self, column: Column<M, T>) -> BoxFuture<'static, Result<Vec<T>>> {
        self.retyped::<()>().pluck(column)
    }

    /// The first row's value of one column, as the column's type, or `None` when no row matches.
    /// An `Option` column returns `Some(None)` when the value is NULL.
    ///
    /// ```no_run
    /// # use laravel::model::model;
    /// # #[model] #[derive(Clone)] pub struct Post { pub id: i64, pub slug: String }
    /// # async fn example() -> laravel::Result<()> {
    /// let slug = Post::query().filter(Post::id.eq(1)).value(Post::slug).await?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    /// Fails when the connection can't be resolved, or on query or decoding errors.
    #[track_caller]
    pub fn value<T: Decode + Send + 'static>(&self, column: Column<M, T>) -> BoxFuture<'static, Result<Option<T>>> {
        let values = self.retyped::<()>().limit(1).pluck(column);
        Box::pin(async move { Ok(values.await?.into_iter().next()) })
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
        let row = self.model_rows().sole::<M>();
        async move {
            let mut model = row.await?;
            load_all(&loaders, std::slice::from_mut(&mut model), location).await?;
            Ok(model)
        }
    }

    /// The query that reads the models' rows: the model's own columns unless the query selects
    /// others, and the columns its loaders match by.
    pub(super) fn model_rows(&self) -> Builder {
        let mut query = self.retyped::<()>();
        if query.select.columns.is_empty() {
            // A joined table's columns would replace the model's columns of the same names, such as `id`.
            query.select.columns.push(col(format!("{}.*", M::META.table)).into());
        }
        for loader in &self.eager {
            query.select.select_missing(loader.parent_column());
        }
        query
    }

    /// Stream the matching models from one query, without loading them all.
    ///
    /// # Errors
    /// Fails when the query loads relations, which `cursor` can't do because it reads one row at a
    /// time; use [`Self::lazy_by_id`] instead. Also fails as [`Builder::cursor`] does.
    #[track_caller]
    pub fn cursor(&self) -> BoxStream<'static, Result<M>> {
        if !self.eager.is_empty() {
            let message = "`cursor` reads one row at a time, so it can't load relations; use `lazy_by_id` instead";
            let error = crate::abort_with(500, message).at(Location::caller());
            return Box::pin(futures_util::stream::once(async { Err(error) }));
        }
        self.model_rows().cursor::<M>()
    }

    /// Stream pages of `size` models, fetched with a limit and an offset. The query needs an
    /// `order_by`, as [`Builder::chunk`] does.
    ///
    /// # Errors
    /// Fails as [`Builder::chunk`] does.
    #[track_caller]
    pub fn chunk(&self, size: u64) -> BoxStream<'static, Result<Vec<M>>> {
        self.loading(self.model_rows().chunk::<M>(size))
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
        self.loading(self.model_rows().chunk_by_id::<M>(size, M::META.key.expr()))
    }

    /// Stream models one at a time, fetched in pages of `size` like [`Self::chunk_by_id`].
    ///
    /// # Errors
    /// Fails as [`Self::chunk_by_id`] does.
    #[track_caller]
    pub fn lazy_by_id(&self, size: u64) -> BoxStream<'static, Result<M>> {
        let mut pages = self.chunk_by_id(size);
        Box::pin(async_stream::try_stream! {
            while let Some(page) = pages.try_next().await? {
                for model in page {
                    yield model;
                }
            }
        })
    }

    /// `pages` with the query's relations loaded into each page.
    #[track_caller]
    fn loading(&self, pages: BoxStream<'static, Result<Vec<M>>>) -> BoxStream<'static, Result<Vec<M>>> {
        let loaders = self.eager.clone();
        let location = self.call_site();
        Box::pin(pages.and_then(move |models| loaded(loaders.clone(), models, location)))
    }
}
