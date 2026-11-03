//! Relations: their definitions, eager loading, and the conditions that filter by related rows.

use std::any::{TypeId, type_name};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::hash::Hash;
use std::marker::PhantomData;
use std::ops::Deref;
use std::panic::Location;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use futures_util::future::BoxFuture;

use super::loaded::Slot;
use super::query::__query;
use super::{Column, Draft, Model, Pivot};
use crate::Result;
use crate::db::template::TableName;
use crate::db::{AnyRow, Builder, Condition, Decode, Expr, FromRow, IntoCondition, IntoExpr, Requalify, Source};
use crate::db::{SourceKind, col, exists, row_number};

/// The most keys that one eager-loading query binds. Larger key lists run as several queries, so
/// none exceeds a database's limit on bound parameters...
const CHUNK: usize = 1000;

const THROUGH: &str = "laravel_through_key";
const ROW: &str = "laravel_row";
const RANKED: &str = "laravel_ranked";
const COUNT: &str = "laravel_count";

/// A relation method used as a value, such as `User::posts`, which names the relation in `with`,
/// `has`, and `with_count`.
///
/// `#[model]` generates a method for each relation field, and the method is the relation. A
/// relation method of `User` takes `&User`, so a `User` query only takes relations of `User`:
///
/// ```no_run
/// # async fn example() -> laravel::Result<()> {
/// use laravel::model::{HasMany, Relation, model};
///
/// #[model]
/// #[derive(Clone)]
/// pub struct User {
///     pub id: i64,
///     #[has_many]
///     pub posts: HasMany<Post>,
/// }
///
/// #[model]
/// #[derive(Clone)]
/// pub struct Post {
///     pub id: i64,
///     pub user_id: i64,
///     pub votes: i64,
///     #[has_many]
///     pub comments: HasMany<Comment>,
/// }
///
/// #[model]
/// #[derive(Clone)]
/// pub struct Comment {
///     pub id: i64,
///     pub post_id: i64,
/// }
///
/// let users = User::query()
///     .filter(User::posts.exists() | User::id.eq(1))
///     .with(User::posts.with(Post::comments))
///     .with(User::posts.query(|posts| posts.filter(Post::votes.gt(10)).limit(3)))
///     .get()
///     .await?;
/// # Ok(()) }
/// ```
///
/// A relation of another model doesn't compile:
///
/// ```compile_fail
/// # use laravel::model::{HasMany, model};
/// # #[model] #[derive(Clone)] pub struct User { pub id: i64, #[has_many] pub posts: HasMany<Post> }
/// # #[model] #[derive(Clone)] pub struct Post { pub id: i64, pub user_id: i64, #[has_many] pub comments: HasMany<Comment> }
/// # #[model] #[derive(Clone)] pub struct Comment { pub id: i64, pub post_id: i64 }
/// let query = User::query().with(Post::comments);
/// ```
///
/// ```compile_fail
/// # use laravel::model::{HasMany, model};
/// # #[model] #[derive(Clone)] pub struct User { pub id: i64, #[has_many] pub posts: HasMany<Post> }
/// # #[model] #[derive(Clone)] pub struct Post { pub id: i64, pub user_id: i64, #[has_many] pub comments: HasMany<Comment> }
/// # #[model] #[derive(Clone)] pub struct Comment { pub id: i64, pub post_id: i64 }
/// let query = User::query().has(Post::comments);
/// ```
///
/// A nested relation must be a relation of the related model:
///
/// ```compile_fail
/// # use laravel::model::{HasMany, Relation, model};
/// # #[model] #[derive(Clone)] pub struct User { pub id: i64, #[has_many] pub posts: HasMany<Post> }
/// # #[model] #[derive(Clone)] pub struct Post { pub id: i64, pub user_id: i64 }
/// let query = User::query().with(User::posts.with(User::posts));
/// ```
///
/// The methods `with`, `query`, and `exists` need this trait in scope. `laravel::prelude` brings
/// it in.
///
/// The trait is implemented for every function from `&M` to a [`RelationQuery`], so the compiler checks
/// the parent and related models. A function that `#[model]` didn't generate for a relation field
/// panics when a query takes it.
pub trait Relation<M: Model>: Copy + Send + Sync + 'static {
    /// The model the relation returns.
    type Related: Model;

    /// What the relation method returns: a [`One`], a model query, or a [`Pivot`].
    type Query: RelationQuery<Related = Self::Related>;

    /// Load this relation and, into each related model, `relation`.
    ///
    /// # Panics
    /// Panics when `self` isn't a relation method that `#[model]` generated.
    #[track_caller]
    fn with(self, relation: impl IntoEager<Self::Related>) -> Eager<M, Self::Query> {
        Eager::new(self.__relation(), __query::<Self::Related>().with(relation))
    }

    /// Load this relation with the related query's clauses, such as filters, an ordering, and a
    /// limit. A limit and an offset apply to each parent's models.
    ///
    /// # Panics
    /// Panics when `self` isn't a relation method that `#[model]` generated.
    #[track_caller]
    fn query(self, clauses: impl FnOnce(Builder<Self::Related>) -> Builder<Self::Related>) -> Eager<M, Self::Query> {
        Eager::new(self.__relation(), clauses(__query::<Self::Related>()))
    }

    /// The condition that a model has at least one related row, as a correlated `exists`
    /// subquery, to combine with `|` or nest in [`Builder::has_where`].
    ///
    /// # Panics
    /// Panics when `self` isn't a relation method that `#[model]` generated.
    #[track_caller]
    fn exists(self) -> Condition {
        self.__relation().exists(__query::<Self::Related>())
    }

    #[doc(hidden)]
    #[track_caller]
    fn __relation(self) -> &'static dyn AnyRelation<M, Self::Related> {
        M::__relation(TypeId::of::<Self>())
            .and_then(|relation| relation.downcast_ref::<&'static dyn AnyRelation<M, Self::Related>>())
            .copied()
            .unwrap_or_else(|| {
                panic!(
                    "`{}` isn't a relation of `{}`; pass a method that `#[model]` generates for a relation field",
                    type_name::<Self>(),
                    M::META.name,
                )
            })
    }
}

impl<M: Model, Q: RelationQuery, F: Fn(&M) -> Q + Copy + Send + Sync + 'static> Relation<M> for F {
    type Related = Q::Related;
    type Query = Q;
}

/// What a relation method returns: a [`One`] for `#[belongs_to]` and `#[has_one]`, a model query
/// for `#[has_many]`, or a [`Pivot`] for `#[belongs_to_many]`.
pub trait RelationQuery: 'static {
    /// The model the query returns.
    type Related: Model;
}

impl<N: Model> RelationQuery for One<N> {
    type Related = N;
}

impl<N: Model> RelationQuery for Builder<N> {
    type Related = N;
}

impl<P: Model, N: Model> RelationQuery for Pivot<P, N> {
    type Related = N;
}

/// What the method of a relation that holds a list returns, which [`Builder::with_count`] counts:
/// the query of a `#[has_many]` relation, or the [`Pivot`] of a `#[belongs_to_many]` relation.
#[diagnostic::on_unimplemented(
    message = "`with_count` counts a list of related models, and this relation holds one model",
    label = "this relation's method returns `{Self}`",
    note = "load a `#[belongs_to]` or `#[has_one]` relation with `with` instead"
)]
pub trait Countable: RelationQuery {}

impl<N: Model> Countable for Builder<N> {}

impl<P: Model, N: Model> Countable for Pivot<P, N> {}

/// The related model of one parent through a `#[belongs_to]` or `#[has_one]` relation, such as
/// `post.user()`: a query of it.
///
/// It derefs to the query, so `post.user().first()` and `user.profile().create(..)` work. Call
/// [`query`](Self::query) to add clauses.
///
/// ```no_run
/// use laravel::model::{BelongsTo, model};
///
/// #[model]
/// #[derive(Clone)]
/// pub struct Post {
///     pub id: i64,
///     pub user_id: i64,
///     #[belongs_to]
///     pub user: BelongsTo<User>,
/// }
///
/// #[model]
/// #[derive(Clone)]
/// pub struct User {
///     pub id: i64,
///     pub active: bool,
/// }
///
/// # async fn example(post: Post) -> laravel::Result<()> {
/// let author: Option<User> = post.user().first().await?;
/// let active = post.user().query().filter(User::active.eq(true)).exists().await?;
/// # Ok(()) }
/// ```
pub struct One<N> {
    query: Builder<N>,
}

impl<N: Model> One<N> {
    #[doc(hidden)]
    pub const fn __new(query: Builder<N>) -> Self {
        Self { query }
    }

    /// The query of the related model, to add clauses to.
    pub fn query(self) -> Builder<N> {
        self.query
    }
}

impl<N> Deref for One<N> {
    type Target = Builder<N>;

    fn deref(&self) -> &Builder<N> {
        &self.query
    }
}

impl<N> fmt::Debug for One<N> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_tuple("One").field(&self.query).finish()
    }
}

/// A relation to load into the models of a query, with the clauses of its own query. Build one
/// with [`Relation::with`] or [`Relation::query`]. `Q` is what the relation method returns, such
/// as `Builder<Post>` for `User::posts`.
#[must_use = "an eager load does nothing until a query takes it"]
pub struct Eager<M: 'static, Q: RelationQuery> {
    relation: &'static dyn AnyRelation<M, Q::Related>,
    query: Builder<Q::Related>,
    returns: PhantomData<fn() -> Q>,
}

impl<M: Model, Q: RelationQuery> Eager<M, Q> {
    const fn new(relation: &'static dyn AnyRelation<M, Q::Related>, query: Builder<Q::Related>) -> Self {
        Self {
            relation,
            query,
            returns: PhantomData,
        }
    }

    /// Also load `relation` into each related model.
    pub fn with(mut self, relation: impl IntoEager<Q::Related>) -> Self {
        self.query = self.query.with(relation);
        self
    }

    fn counted(self) -> Counted<M, Q> {
        Counted(self)
    }
}

/// A relation that [`Builder::with`] and `load` take: a relation method such as `User::posts`, or
/// an [`Eager`] built from one.
#[diagnostic::on_unimplemented(
    message = "`{Self}` isn't a relation of `{M}`",
    label = "expected a relation of `{M}`",
    note = "pass a relation method of `{M}`, such as `{M}::posts`, or one with `.with(..)` or `.query(..)`"
)]
pub trait IntoEager<M: Model> {
    /// What the relation method returns.
    type Query: RelationQuery;

    /// The relation with its query.
    fn into_eager(self) -> Eager<M, Self::Query>;
}

impl<M: Model, Q: RelationQuery> IntoEager<M> for Eager<M, Q> {
    type Query = Q;

    fn into_eager(self) -> Self {
        self
    }
}

impl<M: Model, R: Relation<M>> IntoEager<M> for R {
    type Query = R::Query;

    #[track_caller]
    fn into_eager(self) -> Eager<M, R::Query> {
        Eager::new(self.__relation(), __query::<R::Related>())
    }
}

/// Puts what one `with` or `with_count` asked for into the models a query returned.
pub(crate) trait Loader<M>: Send + Sync {
    fn load<'a>(&'a self, models: &'a mut [M], location: &'static Location<'static>) -> BoxFuture<'a, Result<()>>;

    /// The column of `M` that holds the key the relation matches, which a query's `select` needs.
    fn parent_column(&self) -> Expr;
}

impl<M: Model, Q: RelationQuery> Loader<M> for Eager<M, Q> {
    fn load<'a>(&'a self, models: &'a mut [M], location: &'static Location<'static>) -> BoxFuture<'a, Result<()>> {
        self.relation.load(models, self.query.clone(), location)
    }

    fn parent_column(&self) -> Expr {
        self.relation.parent_column()
    }
}

struct Counted<M: 'static, Q: RelationQuery>(Eager<M, Q>);

impl<M: Model, Q: RelationQuery> Loader<M> for Counted<M, Q> {
    fn load<'a>(&'a self, models: &'a mut [M], location: &'static Location<'static>) -> BoxFuture<'a, Result<()>> {
        self.0.relation.count(models, self.0.query.clone(), location)
    }

    fn parent_column(&self) -> Expr {
        self.0.relation.parent_column()
    }
}

/// Methods that load and filter by a model's relations.
impl<M: Model> Builder<M> {
    /// Load `relation` into the models the query returns, with one query per level of the
    /// relation. Pass a relation method, such as `User::posts`, or an [`Eager`] built from one.
    ///
    /// ```no_run
    /// # use laravel::model::{HasMany, model};
    /// # #[model] #[derive(Clone)] pub struct User { pub id: i64, #[has_many] pub posts: HasMany<Post> }
    /// # #[model] #[derive(Clone)] pub struct Post { pub id: i64, pub user_id: i64, pub title: String }
    /// # async fn example() -> laravel::Result<()> {
    /// let users = User::query().with(User::posts).get().await?;
    /// let titles: Vec<&str> = users[0].posts.iter().map(|post| post.title.as_str()).collect();
    /// # Ok(()) }
    /// ```
    pub fn with(mut self, relation: impl IntoEager<M>) -> Self {
        self.eager.push(Arc::new(relation.into_eager()));
        self
    }

    /// Count the related rows of a `HasMany` or `BelongsToMany` relation, without loading them.
    /// The relation field's `count()` returns the number.
    ///
    /// ```no_run
    /// # use laravel::model::{HasMany, model};
    /// # #[model] #[derive(Clone)] pub struct User { pub id: i64, #[has_many] pub posts: HasMany<Post> }
    /// # #[model] #[derive(Clone)] pub struct Post { pub id: i64, pub user_id: i64 }
    /// # async fn example() -> laravel::Result<()> {
    /// let user = User::query().with_count(User::posts).find_or_fail(1).await?;
    /// let posts: u64 = user.posts.count();
    /// # Ok(()) }
    /// ```
    ///
    /// A relation that holds one model doesn't compile:
    ///
    /// ```compile_fail
    /// # use laravel::model::{BelongsTo, model};
    /// # #[model] #[derive(Clone)] pub struct User { pub id: i64 }
    /// # #[model] #[derive(Clone)] pub struct Post { pub id: i64, pub user_id: i64, #[belongs_to] pub user: BelongsTo<User> }
    /// let query = Post::query().with_count(Post::user);
    /// ```
    pub fn with_count(mut self, relation: impl IntoEager<M, Query: Countable>) -> Self {
        self.eager.push(Arc::new(relation.into_eager().counted()));
        self
    }

    /// Keep the models that have at least one related row.
    pub fn has<R: Relation<M>>(self, relation: R) -> Self {
        self.filter(relation.exists())
    }

    /// Keep the models that have at least one related row that meets `condition`.
    ///
    /// ```no_run
    /// # use laravel::model::{HasMany, Relation, model};
    /// # #[model] #[derive(Clone)] pub struct User { pub id: i64, #[has_many] pub posts: HasMany<Post> }
    /// # #[model] #[derive(Clone)] pub struct Post { pub id: i64, pub user_id: i64, pub votes: i64, #[has_many] pub comments: HasMany<Comment> }
    /// # #[model] #[derive(Clone)] pub struct Comment { pub id: i64, pub post_id: i64 }
    /// # async fn example() -> laravel::Result<()> {
    /// let users = User::query().has_where(User::posts, Post::votes.gt(10) & Post::comments.exists()).get().await?;
    /// # Ok(()) }
    /// ```
    #[track_caller]
    pub fn has_where<R: Relation<M>>(self, relation: R, condition: impl IntoCondition) -> Self {
        let related = __query::<R::Related>().filter(condition);
        self.filter(relation.__relation().exists(related))
    }

    /// Keep the models that have no related row.
    pub fn doesnt_have<R: Relation<M>>(self, relation: R) -> Self {
        self.filter(!relation.exists())
    }
}

/// Run each loader over `models`.
pub(super) async fn load_all<M>(
    loaders: &[Arc<dyn Loader<M>>],
    models: &mut [M],
    location: &'static Location<'static>,
) -> Result<()> {
    if models.is_empty() {
        return Ok(());
    }
    for loader in loaders {
        loader.load(models, location).await?;
    }

    Ok(())
}

#[doc(hidden)]
#[track_caller]
pub fn __load<'a, M: Model>(
    models: &'a mut [M],
    relation: impl IntoEager<M> + 'a,
) -> impl Future<Output = Result<()>> + Send + 'a {
    let location = Location::caller();
    let eager = relation.into_eager();
    async move { eager.load(models, location).await }
}

/// Load relations into models you already have.
///
/// ```no_run
/// # use laravel::model::{HasMany, model};
/// # #[model] #[derive(Clone)] pub struct User { pub id: i64, #[has_many] pub posts: HasMany<Post> }
/// # #[model] #[derive(Clone)] pub struct Post { pub id: i64, pub user_id: i64 }
/// # async fn example() -> laravel::Result<()> {
/// use laravel::model::LoadRelations;
///
/// let mut users = User::all().await?;
/// users.load(User::posts).await?;
/// # Ok(()) }
/// ```
pub trait LoadRelations<M: Model> {
    /// Load `relation` into every model, with one query per level of the relation.
    ///
    /// # Errors
    /// Fails on query or mapping errors, and when a relation that always has a row finds none.
    fn load<'a>(&'a mut self, relation: impl IntoEager<M> + 'a) -> impl Future<Output = Result<()>> + Send + 'a;
}

impl<M: Model> LoadRelations<M> for [M] {
    #[track_caller]
    fn load<'a>(&'a mut self, relation: impl IntoEager<M> + 'a) -> impl Future<Output = Result<()>> + Send + 'a {
        __load(self, relation)
    }
}

/// The type of a relation method, for matching a method with its relation.
#[doc(hidden)]
pub fn __method_id<F: 'static>(_: &F) -> TypeId {
    TypeId::of::<F>()
}

/// A relation of `P` to `N`, with the parent's and related model's types and nothing else.
#[doc(hidden)]
pub trait AnyRelation<P, N>: Send + Sync + 'static {
    /// The relation's name, such as `User::posts`.
    fn name(&self) -> &'static str;

    fn parent_column(&self) -> Expr;

    /// The related rows of one parent.
    fn query(&self, parent: &P) -> Builder<N>;

    fn load<'a>(
        &'a self,
        parents: &'a mut [P],
        query: Builder<N>,
        location: &'static Location<'static>,
    ) -> BoxFuture<'a, Result<()>>;

    fn count<'a>(
        &'a self,
        parents: &'a mut [P],
        query: Builder<N>,
        location: &'static Location<'static>,
    ) -> BoxFuture<'a, Result<()>>;

    /// Whether a parent has a related row that `query` returns.
    fn exists(&self, query: Builder<N>) -> Condition;

    /// The pivot table of a `#[belongs_to_many]` relation.
    fn pivot_table(&self) -> Option<&PivotTable>;
}

/// How a relation's parent and related rows share a key.
enum Kind<N, K> {
    /// The related table's column holds the parent's key. The function puts the key into a draft
    /// of a related row, as the column's type.
    Has(fn(&mut Draft<N>, &'static str, K)),
    /// The parent's column holds the related row's key.
    BelongsTo,
    /// A pivot table's rows hold both keys.
    BelongsToMany(PivotTable),
}

impl<N, K> fmt::Debug for Kind<N, K> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Has(_) => formatter.write_str("Has"),
            Self::BelongsTo => formatter.write_str("BelongsTo"),
            Self::BelongsToMany(table) => formatter.debug_tuple("BelongsToMany").field(table).finish(),
        }
    }
}

fn fill_foreign_key<N, K, F>(draft: &mut Draft<N>, column: &'static str, key: K)
where
    F: ForeignKey<K> + IntoExpr + Clone + Send + Sync + 'static,
{
    draft.put(column, F::__from_key(key));
}

/// The table that links the rows of a `#[belongs_to_many]` relation.
#[doc(hidden)]
#[derive(Debug)]
pub struct PivotTable {
    pub(super) table: &'static str,
    /// The column that holds the parent's key.
    pub(super) foreign_pivot_key: &'static str,
    /// The column that holds the related model's key.
    pub(super) related_pivot_key: &'static str,
}

/// A relation field, as `#[model]` declares it. `K` is the type of the key the parent and related
/// rows share, and `S` is the field's type.
#[doc(hidden)]
pub struct Definition<P, N, K, S> {
    name: &'static str,
    kind: Kind<N, K>,
    /// The column of the parent's table that holds the shared key.
    parent_column: &'static str,
    parent_key: fn(&P) -> Option<&K>,
    /// The column of the related table that holds the shared key, or that the pivot table refers to.
    related_column: &'static str,
    field: fn(&mut P) -> &mut S,
    related: PhantomData<fn() -> N>,
}

impl<P, N, K, S> fmt::Debug for Definition<P, N, K, S> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Definition")
            .field("name", &self.name)
            .field("kind", &self.kind)
            .field("parent_column", &self.parent_column)
            .field("related_column", &self.related_column)
            .finish()
    }
}

impl<M, Q: RelationQuery> fmt::Debug for Eager<M, Q> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Eager")
            .field("relation", &self.relation.name())
            .field("query", &self.query)
            .finish()
    }
}

impl<P, N, K, S> Definition<P, N, K, S> {
    /// `#[has_one]` and `#[has_many]`: `foreign`, a column of the related model, holds the key in
    /// the parent's `local` column.
    pub const fn has<F>(
        name: &'static str,
        local: &'static str,
        parent_key: fn(&P) -> Option<&K>,
        foreign: Column<N, F>,
        field: fn(&mut P) -> &mut S,
    ) -> Self
    where
        F: ForeignKey<K> + IntoExpr + Clone + Send + Sync + 'static,
    {
        Self {
            name,
            kind: Kind::Has(fill_foreign_key::<N, K, F>),
            parent_column: local,
            parent_key,
            related_column: foreign.name(),
            field,
            related: PhantomData,
        }
    }

    /// `#[belongs_to]`: the parent's `foreign` column holds the key in `owner`, a column of the
    /// related model.
    pub const fn belongs_to(
        name: &'static str,
        foreign: &'static str,
        parent_key: fn(&P) -> Option<&K>,
        owner: Column<N, K>,
        field: fn(&mut P) -> &mut S,
    ) -> Self {
        Self {
            name,
            kind: Kind::BelongsTo,
            parent_column: foreign,
            parent_key,
            related_column: owner.name(),
            field,
            related: PhantomData,
        }
    }

    /// `#[belongs_to_many]`: the rows of the pivot `table` hold the parent's key in
    /// `foreign_pivot_key` and the related model's key in `related_pivot_key`.
    #[expect(
        clippy::too_many_arguments,
        reason = "each argument is one of the macro's relation options"
    )]
    pub const fn belongs_to_many(
        name: &'static str,
        table: &'static str,
        foreign_pivot_key: &'static str,
        related_pivot_key: &'static str,
        parent: &'static str,
        parent_key: fn(&P) -> Option<&K>,
        related: &'static str,
        field: fn(&mut P) -> &mut S,
    ) -> Self {
        Self {
            name,
            kind: Kind::BelongsToMany(PivotTable {
                table,
                foreign_pivot_key,
                related_pivot_key,
            }),
            parent_column: parent,
            parent_key,
            related_column: related,
            field,
            related: PhantomData,
        }
    }
}

impl<P, N, K, S> Definition<P, N, K, S>
where
    P: Model,
    N: Model,
    K: Clone + Eq + Hash + Decode + IntoExpr + Send + Sync + 'static,
    S: Slot<N>,
{
    /// The related-side column that holds the parent's key.
    fn through(&self) -> Expr {
        match self.kind {
            Kind::Has(_) | Kind::BelongsTo => col(format!("{}.{}", N::META.table, self.related_column)),
            Kind::BelongsToMany(PivotTable {
                table,
                foreign_pivot_key,
                ..
            }) => col(format!("{table}.{foreign_pivot_key}")),
        }
    }

    /// `query` joined to the pivot table, for a pivot relation.
    fn related(&self, query: Builder<N>) -> Builder<N> {
        let Kind::BelongsToMany(PivotTable {
            table,
            related_pivot_key,
            ..
        }) = self.kind
        else {
            return query;
        };
        let on =
            col(format!("{table}.{related_pivot_key}")).eq(col(format!("{}.{}", N::META.table, self.related_column)));
        query.join(table, on)
    }

    /// The distinct keys of `parents`, in order.
    fn keys(&self, parents: &[P]) -> Vec<K> {
        let mut seen = HashSet::new();
        parents
            .iter()
            .filter_map(self.parent_key)
            .filter(|key| seen.insert(*key))
            .cloned()
            .collect()
    }

    /// Put each parent's related models into its field. Parents that share a key get copies.
    fn distribute(&self, parents: &mut [P], rows: Vec<(K, N)>) -> Result<()> {
        let mut related: HashMap<K, Vec<N>> = HashMap::new();
        for (key, model) in rows {
            related.entry(key).or_default().push(model);
        }
        let mut sharing: HashMap<K, usize> = HashMap::new();
        for key in parents.iter().filter_map(self.parent_key) {
            *sharing.entry(key.clone()).or_default() += 1;
        }

        for parent in parents {
            let models = match (self.parent_key)(parent).cloned() {
                Some(key) => {
                    let remaining = sharing.get_mut(&key).expect("every parent key is counted");
                    *remaining -= 1;
                    if *remaining == 0 {
                        related.remove(&key).unwrap_or_default()
                    } else {
                        related.get(&key).cloned().unwrap_or_default()
                    }
                }
                None => Vec::new(),
            };
            (self.field)(parent).fill(models, self.name)?;
        }

        Ok(())
    }
}

impl<P, N, K, S> AnyRelation<P, N> for Definition<P, N, K, S>
where
    P: Model,
    N: Model,
    K: Clone + Eq + Hash + Decode + IntoExpr + Send + Sync + 'static,
    S: Slot<N>,
{
    fn name(&self) -> &'static str {
        self.name
    }

    fn parent_column(&self) -> Expr {
        col(format!("{}.{}", P::META.table, self.parent_column))
    }

    fn query(&self, parent: &P) -> Builder<N> {
        let query = self.related(__query::<N>());
        let Some(key) = (self.parent_key)(parent) else {
            return query.filter(Condition::never());
        };
        let mut query = query.filter(self.through().eq(key.clone()));
        if let Kind::Has(fill) = self.kind {
            fill(&mut query.creates, self.related_column, key.clone());
        }

        query
    }

    fn load<'a>(
        &'a self,
        parents: &'a mut [P],
        query: Builder<N>,
        location: &'static Location<'static>,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let keys = self.keys(parents);
            let column = col(format!("{}.{}", N::META.table, self.related_column));
            let rows = related_rows(self.related(query), self.through(), column, keys, location).await?;
            self.distribute(parents, rows).map_err(|error| error.at(location))
        })
    }

    fn count<'a>(
        &'a self,
        parents: &'a mut [P],
        query: Builder<N>,
        location: &'static Location<'static>,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let through = self.through();
            let mut counting = self.related(query).retyped::<()>().called_at(location);
            counting.select.columns = vec![through.clone().alias(THROUGH), col("*").count().alias(COUNT)];
            counting.select.group_by = vec![through.clone()];
            counting.select.order_by.clear();
            counting.select.limit = None;
            counting.select.offset = None;

            let mut counts = HashMap::new();
            for keys in self.keys(parents).chunks(CHUNK) {
                let chunk = counting.clone().filter(through.clone().is_in(keys.iter().cloned()));
                for Count(key, count) in chunk.get::<Count<K>>().await? {
                    counts.insert(key, count);
                }
            }
            for parent in parents {
                let count = (self.parent_key)(parent).and_then(|key| counts.get(key)).copied();
                (self.field)(parent).set_count(count.unwrap_or(0));
            }

            Ok(())
        })
    }

    fn exists(&self, query: Builder<N>) -> Condition {
        let mut query = self.related(query);
        let mut through = self.through();
        // When the subquery reads the outer query's table, as a self-relation does or as a global
        // scope's join can, it names it differently, so the outer table's columns stay correlated.
        let parent = TableName::parse(P::META.table);
        let reads_parent =
            |source: &Source| matches!(&source.0, SourceKind::Table { name, alias: None } if *name == parent);
        let joins: Vec<usize> = (0..query.select.joins.len())
            .filter(|&index| reads_parent(&query.select.joins[index].source))
            .collect();
        if reads_parent(&query.select.from) || !joins.is_empty() {
            static ALIASES: AtomicU64 = AtomicU64::new(0);
            let alias = format!("laravel_reserved_{}", ALIASES.fetch_add(1, Ordering::Relaxed));
            let table: Vec<String> = P::META.table.split('.').map(str::to_owned).collect();
            let requalify = Requalify {
                table: &table,
                alias: &alias,
            };
            requalify.select(&mut query.select);
            requalify.expr(&mut through);
            let aliased = || Source::from(format!("{} as {alias}", P::META.table));
            if reads_parent(&query.select.from) {
                query.select.from = aliased();
            }
            for index in joins {
                query.select.joins[index].source = aliased();
            }
        }

        exists(query.filter(through.eq(self.parent_column())))
    }

    fn pivot_table(&self) -> Option<&PivotTable> {
        match &self.kind {
            Kind::BelongsToMany(table) => Some(table),
            Kind::Has(_) | Kind::BelongsTo => None,
        }
    }
}

/// The rows of `query` whose `through` column holds one of `keys`, each with that key, and with
/// the query's own relations loaded.
async fn related_rows<N: Model, K>(
    query: Builder<N>,
    through: Expr,
    column: Expr,
    keys: Vec<K>,
    location: &'static Location<'static>,
) -> Result<Vec<(K, N)>>
where
    K: Clone + Decode + IntoExpr + Send + 'static,
{
    if keys.is_empty() {
        return Ok(Vec::new());
    }
    let loaders = query.eager.clone();
    let mut rows = query.model_rows().called_at(location);
    rows.select.select_missing(column);
    rows.select.columns.push(through.clone().alias(THROUGH));
    let per_parent = rows.select.limit.is_some() || rows.select.offset.is_some();

    let mut related = Vec::new();
    for keys in keys.chunks(CHUNK) {
        let chunk = rows.clone().filter(through.clone().is_in(keys.iter().cloned()));
        let chunk = if per_parent {
            ranked::<N>(chunk, through.clone())
        } else {
            chunk
        };
        related.extend(chunk.get::<Related<K, N>>().await?);
    }

    let (keys, mut models): (Vec<K>, Vec<N>) = related.into_iter().map(|Related(key, model)| (key, model)).unzip();
    load_all(&loaders, &mut models, location).await?;

    Ok(keys.into_iter().zip(models).collect())
}

/// Apply `query`'s limit and offset to each parent's rows: number the rows of each key in the
/// query's order, then keep the numbers in range.
fn ranked<N: Model>(mut query: Builder, through: Expr) -> Builder {
    let limit = query.select.limit.take();
    let offset = query.select.offset.take().unwrap_or(0);
    let mut order = std::mem::take(&mut query.select.order_by);
    if order.is_empty() {
        order.push(N::META.key.asc());
    }
    query.select.columns.push(row_number(vec![through], order).alias(ROW));

    let row = col(format!("{RANKED}.{ROW}"));
    query
        .wrapped(RANKED)
        .filter(row.clone().gt(offset))
        .filter(limit.map(|limit| row.clone().le(offset.saturating_add(limit))))
        .order_by(row)
}

/// A related model with the parent key it was found by.
struct Related<K, N>(K, N);

impl<K: Decode, N: Model> FromRow for Related<K, N> {
    fn from_row(row: &AnyRow) -> Result<Self> {
        Ok(Self(row.try_get(THROUGH)?, N::from_row(row)?))
    }
}

/// A parent key with the number of its related rows.
struct Count<K>(K, u64);

impl<K: Decode> FromRow for Count<K> {
    fn from_row(row: &AnyRow) -> Result<Self> {
        Ok(Self(row.try_get(THROUGH)?, row.try_get(COUNT)?))
    }
}

/// A foreign key field's value as the key it refers to: a `K`, or an `Option<K>` that holds no key
/// when it's `None`.
#[diagnostic::on_unimplemented(
    message = "a `{Self}` field can't hold a `{K}` key",
    label = "expected a field of the key's type",
    note = "give the foreign key field the type of the key it refers to, or `Option` of it"
)]
pub trait ForeignKey<K> {
    /// The key, or `None` when the field holds none.
    fn key(&self) -> Option<&K>;

    #[doc(hidden)]
    fn __from_key(key: K) -> Self;
}

impl<K> ForeignKey<K> for K {
    fn key(&self) -> Option<&K> {
        Some(self)
    }

    fn __from_key(key: K) -> Self {
        key
    }
}

impl<K> ForeignKey<K> for Option<K> {
    fn key(&self) -> Option<&K> {
        self.as_ref()
    }

    fn __from_key(key: K) -> Self {
        Some(key)
    }
}
