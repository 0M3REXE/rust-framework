//! Writing a many-to-many relation's pivot rows: `attach`, `detach`, `sync`, and `toggle`.

use std::collections::HashSet;
use std::ops::Deref;
use std::panic::Location;

use super::query::on;
use super::relation::{AnyRelation, PivotTable};
use super::{Fill, Model};
use crate::Result;
use crate::db::{Builder, Source, Values, col};

/// The related models of one parent through a `#[belongs_to_many]` relation, such as
/// `post.tags()`: a query of them, and the writes to the pivot table that links them.
///
/// It derefs to the query, so `post.tags().get()` and `post.tags().count()` work. Call
/// [`query`](Self::query) to add clauses.
///
/// ```no_run
/// use laravel::model::{BelongsToMany, model};
///
/// #[model]
/// #[derive(Clone)]
/// pub struct Post {
///     pub id: i64,
///     #[belongs_to_many]
///     pub tags: BelongsToMany<Tag>,
/// }
///
/// #[model]
/// #[derive(Clone)]
/// pub struct Tag {
///     pub id: i64,
///     pub name: String,
/// }
///
/// # async fn example(post: Post) -> laravel::Result<()> {
/// post.tags().attach([1, 2]).await?;
/// let changes = post.tags().sync([2, 3]).await?;
/// assert_eq!((changes.attached, changes.detached), (vec![3], vec![1]));
/// let tags: Vec<Tag> = post.tags().query().order_by(Tag::name).get().await?;
/// # Ok(()) }
/// ```
pub struct Pivot<P: Model, N: Model> {
    table: &'static PivotTable,
    parent: P::Key,
    query: Builder<N>,
}

/// The related keys that [`Pivot::sync`] and [`Pivot::toggle`] linked and unlinked.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncChanges<K> {
    /// The keys that gained a pivot row, in the order given.
    pub attached: Vec<K>,
    /// The keys that lost their pivot row.
    pub detached: Vec<K>,
}

impl<P: Model, N: Model> Pivot<P, N> {
    #[doc(hidden)]
    pub fn __new(relation: &'static dyn AnyRelation<P, N>, parent: &P) -> Self {
        let table = relation
            .pivot_table()
            .expect("`#[model]` gives a `#[belongs_to_many]` relation a pivot table");

        Self {
            table,
            parent: P::META.key.get(parent).clone(),
            query: relation.query(parent),
        }
    }

    /// The query of the related models, to add clauses to.
    pub fn query(self) -> Builder<N> {
        self.query
    }

    /// Insert a related row from `input`, as [`Builder::create`] does, and attach it.
    ///
    /// # Errors
    /// Fails as [`Builder::create`] and [`Self::attach`] do. When attaching fails, the related row
    /// stays.
    #[track_caller]
    pub fn create<F: Fill<N> + 'static>(&self, input: F) -> impl Future<Output = Result<N>> + Send + use<P, N, F> {
        let location = Location::caller();
        let created = self.query.create(input);
        let pivot = self.clone();
        async move {
            let model = created.await?;
            pivot
                .table(location)
                .insert(pivot.rows([N::META.key.get(&model).clone()]))
                .await?;
            Ok(model)
        }
    }

    /// Insert a related row from each of `inputs`, one at a time, and attach each, as
    /// [`Self::create`] does.
    ///
    /// # Errors
    /// Fails as [`Self::create`] does. Rows inserted and attached before the error stay.
    #[track_caller]
    pub fn create_many<F: Fill<N>, I: IntoIterator<Item = F>>(
        &self,
        inputs: I,
    ) -> impl Future<Output = Result<Vec<N>>> + Send + use<P, N, F, I> {
        let location = Location::caller();
        let created = self.query.create_many(inputs);
        let pivot = self.clone();
        async move {
            let models = created.await?;
            let rows = pivot.rows(models.iter().map(|model| N::META.key.get(model).clone()));
            if !rows.is_empty() {
                pivot.table(location).insert(rows).await?;
            }
            Ok(models)
        }
    }

    /// Insert a pivot row for each of `keys`, in one statement. It doesn't check for existing rows.
    ///
    /// # Errors
    /// Fails on query errors, such as when a unique index on the pivot table already has a row.
    #[track_caller]
    pub fn attach<K: IntoIterator<Item = N::Key>>(
        &self,
        keys: K,
    ) -> impl Future<Output = Result<()>> + Send + use<P, N, K> {
        let location = Location::caller();
        let rows = self.rows(keys);
        let insert = (!rows.is_empty()).then(|| self.table(location).insert(rows));
        async move {
            if let Some(insert) = insert {
                insert.await?;
            }
            Ok(())
        }
    }

    /// Delete the pivot rows of `keys`, and return how many were deleted.
    ///
    /// # Errors
    /// Fails on query errors.
    #[track_caller]
    pub fn detach<K: IntoIterator<Item = N::Key>>(
        &self,
        keys: K,
    ) -> impl Future<Output = Result<u64>> + Send + use<P, N, K> {
        let location = Location::caller();
        let keys: Vec<N::Key> = keys.into_iter().collect();
        let delete = (!keys.is_empty()).then(|| self.rows_of(&keys, location).delete());
        async move {
            match delete {
                Some(delete) => delete.await,
                None => Ok(0),
            }
        }
    }

    /// Link exactly `keys`: attach the ones that aren't linked, and detach the linked ones that
    /// aren't in `keys`. Two syncs of one parent at the same time can both attach a key.
    ///
    /// # Errors
    /// Fails on query errors. Writes made before the error stay.
    #[track_caller]
    pub fn sync<K: IntoIterator<Item = N::Key>>(
        &self,
        keys: K,
    ) -> impl Future<Output = Result<SyncChanges<N::Key>>> + Send + use<P, N, K> {
        let wanted = distinct(keys);
        self.change(move |linked| {
            let keep: HashSet<&N::Key> = wanted.iter().collect();
            let detached = linked.iter().filter(|key| !keep.contains(key)).cloned().collect();
            let linked: HashSet<N::Key> = linked.into_iter().collect();
            let attached = wanted.into_iter().filter(|key| !linked.contains(key)).collect();
            SyncChanges { attached, detached }
        })
    }

    /// Detach the linked keys of `keys`, and attach the others.
    ///
    /// # Errors
    /// Fails on query errors. Writes made before the error stay.
    #[track_caller]
    pub fn toggle<K: IntoIterator<Item = N::Key>>(
        &self,
        keys: K,
    ) -> impl Future<Output = Result<SyncChanges<N::Key>>> + Send + use<P, N, K> {
        let keys = distinct(keys);
        self.change(move |linked| {
            let linked: HashSet<N::Key> = linked.into_iter().collect();
            let (detached, attached) = keys.into_iter().partition(|key| linked.contains(key));
            SyncChanges { attached, detached }
        })
    }

    /// Set `values` on the pivot row of `key`, and return how many rows changed.
    ///
    /// ```no_run
    /// # use laravel::model::{BelongsToMany, model};
    /// # #[model] #[derive(Clone)] pub struct Post { pub id: i64, #[belongs_to_many] pub tags: BelongsToMany<Tag> }
    /// # #[model] #[derive(Clone)] pub struct Tag { pub id: i64 }
    /// # async fn example(post: Post) -> laravel::Result<()> {
    /// post.tags().update_existing_pivot(1, laravel::db::values! { pinned: true }).await?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    /// Fails on query errors.
    #[track_caller]
    pub fn update_existing_pivot(
        &self,
        key: N::Key,
        values: Values,
    ) -> impl Future<Output = Result<u64>> + Send + use<P, N> {
        self.rows_of(&[key], Location::caller()).update(values)
    }

    /// Read the linked keys in order, let `decide` choose the changes, then write them.
    #[track_caller]
    fn change<D: FnOnce(Vec<N::Key>) -> SyncChanges<N::Key> + Send + 'static>(
        &self,
        decide: D,
    ) -> impl Future<Output = Result<SyncChanges<N::Key>>> + Send + use<P, N, D> {
        let location = Location::caller();
        let linked = self
            .table(location)
            .order_by(self.table.related_pivot_key)
            .pluck::<N::Key>(self.table.related_pivot_key);
        let pivot = self.clone();
        async move {
            let changes = decide(linked.await?);
            if !changes.detached.is_empty() {
                pivot.rows_of(&changes.detached, location).delete().await?;
            }
            let rows = pivot.rows(changes.attached.iter().cloned());
            if !rows.is_empty() {
                pivot.table(location).insert(rows).await?;
            }

            Ok(changes)
        }
    }

    /// The parent's pivot rows.
    fn table(&self, location: &'static Location<'static>) -> Builder {
        let PivotTable {
            table,
            foreign_pivot_key,
            ..
        } = self.table;
        Builder::new(on::<P>(), Source::from(*table))
            .called_at(location)
            .filter(col(format!("{table}.{foreign_pivot_key}")).eq(self.parent.clone()))
    }

    /// The parent's pivot rows of `keys`.
    fn rows_of(&self, keys: &[N::Key], location: &'static Location<'static>) -> Builder {
        let column = col(format!("{}.{}", self.table.table, self.table.related_pivot_key));
        self.table(location).filter(column.is_in(keys.iter().cloned()))
    }

    /// A new pivot row for each of `keys`.
    fn rows(&self, keys: impl IntoIterator<Item = N::Key>) -> Vec<Values> {
        keys.into_iter()
            .map(|key| {
                Values::new()
                    .set(self.table.foreign_pivot_key, self.parent.clone())
                    .set(self.table.related_pivot_key, key)
            })
            .collect()
    }
}

impl<P: Model, N: Model> Clone for Pivot<P, N> {
    fn clone(&self) -> Self {
        Self {
            table: self.table,
            parent: self.parent.clone(),
            query: self.query.clone(),
        }
    }
}

impl<P: Model, N: Model> std::fmt::Debug for Pivot<P, N> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Pivot")
            .field("table", &self.table)
            .field("parent", &self.parent)
            .field("query", &self.query)
            .finish()
    }
}

impl<P: Model, N: Model> Deref for Pivot<P, N> {
    type Target = Builder<N>;

    fn deref(&self) -> &Builder<N> {
        &self.query
    }
}

/// `keys` without repeats, in their first order.
fn distinct<K: Clone + Eq + std::hash::Hash>(keys: impl IntoIterator<Item = K>) -> Vec<K> {
    let mut seen = HashSet::new();
    keys.into_iter().filter(|key| seen.insert(key.clone())).collect()
}
