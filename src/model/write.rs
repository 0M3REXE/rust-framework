//! Writing models: `Fill` values, `create`, `update`, and `delete`.

use std::ops::Add;
use std::panic::Location;

use super::lifecycle::{Changes, Created, Deleted, Draft, Entries, Updated, fire};
use super::query::{__query, key_is, on, unscoped};
use super::{Column, KeySource, Model, ModelKey};
use crate::Result;
use crate::db::{Builder, Expr, IntoCondition, IntoExpr, Value, Values, col};
use crate::hash::PasswordHash;
use crate::time::Timestamp;
use futures_util::future::BoxFuture;

/// Column values for a model `M`, which [`create`](super::model) inserts and `update_with` writes to an existing model.
/// Derive it with [`#[derive(Fill)]`](macro@super::Fill). To change a model with a closure
/// instead, use `update`.
#[diagnostic::on_unimplemented(
    message = "`{Self}` can't fill a `{M}`",
    label = "expected a struct that derives `Fill`",
    note = "derive `Fill` with `#[fill({M})]`, or pass a closure to `update` instead"
)]
pub trait Fill<M: Model>: Send {
    /// The values to insert.
    ///
    /// # Errors
    /// Fails when a value can't be prepared, such as when a password can't be hashed.
    fn draft(self) -> impl Future<Output = Result<Draft<M>>> + Send;

    /// Set the values on `model`.
    ///
    /// # Errors
    /// Fails when a value can't be prepared, such as when a password can't be hashed.
    fn apply(self, model: &mut M) -> impl Future<Output = Result<()>> + Send;
}

/// A [`Fill`] field's value, as the value of a column of type `T`: a `T`, a `T` for an
/// `Option<T>` column, or a `String` for a [`PasswordHash`] column, which stores its hash.
#[diagnostic::on_unimplemented(
    message = "a `{Self}` field can't fill a `{T}` column",
    label = "expected a field of the column's type",
    note = "a field fills a column of its own type, a column of `Option` of its type, or, as a `String`, a `PasswordHash` column"
)]
pub trait FillValue<T>: Send {
    /// The column's value.
    ///
    /// # Errors
    /// Fails when the value can't be prepared, such as when a password can't be hashed.
    fn fill(self) -> impl Future<Output = Result<T>> + Send;
}

impl<T: Send> FillValue<T> for T {
    async fn fill(self) -> Result<T> {
        Ok(self)
    }
}

impl<T: Send> FillValue<Option<T>> for T {
    async fn fill(self) -> Result<Option<T>> {
        Ok(Some(self))
    }
}

impl FillValue<PasswordHash> for String {
    async fn fill(self) -> Result<PasswordHash> {
        crate::hash::make(self).await
    }
}

impl<M, T> Column<M, T> {
    #[doc(hidden)]
    pub fn __fill<V: FillValue<T>>(self, value: V) -> impl Future<Output = Result<T>> + Send {
        value.fill()
    }
}

/// Columns of model `M` for [`upsert`](super::model): an array of columns of one type, or a
/// tuple, such as `(User::email, User::votes)`.
pub trait Columns<M> {
    /// The columns' names.
    fn names(self) -> Vec<&'static str>;
}

impl<M, T, const N: usize> Columns<M> for [Column<M, T>; N] {
    fn names(self) -> Vec<&'static str> {
        self.iter().map(Column::name).collect()
    }
}

macro_rules! column_tuples {
    ($(($($item:ident $index:tt),+)),+) => { $(
        impl<M, $($item),+> Columns<M> for ($(Column<M, $item>,)+) {
            fn names(self) -> Vec<&'static str> {
                vec![$(self.$index.name()),+]
            }
        }
    )+ };
}

column_tuples!(
    (A 0),
    (A 0, B 1),
    (A 0, B 1, C 2),
    (A 0, B 1, C 2, D 3),
    (A 0, B 1, C 2, D 3, E 4),
    (A 0, B 1, C 2, D 3, E 4, F 5)
);

#[doc(hidden)]
#[track_caller]
pub fn __create<M: Model, F: Fill<M>>(input: F) -> PendingCreate<M, F> {
    PendingCreate::new(Entries::default(), input, Location::caller())
}

/// A `create` to await, which [`set`](Self::set) can give values that the [`Fill`] input
/// doesn't have, such as the signed-in user's key.
///
/// ```no_run
/// # use laravel::model::{Fill, model};
/// # #[model] #[derive(Clone)] pub struct User { pub id: i64 }
/// # #[model] #[derive(Clone)] pub struct Post { pub id: i64, pub user_id: i64, pub title: String }
/// # #[derive(Fill)] #[fill(Post)] pub struct NewPost { pub title: String }
/// # async fn example(user: User, input: NewPost) -> laravel::Result<()> {
/// let post = Post::create(input).set(Post::user_id, user.id).await?;
/// # Ok(()) }
/// ```
#[must_use = "a create does nothing until it's awaited"]
pub struct PendingCreate<M, F> {
    creates: Entries<M>,
    input: F,
    quietly: bool,
    location: &'static Location<'static>,
}

impl<M: Model, F: Fill<M>> PendingCreate<M, F> {
    pub(crate) const fn new(creates: Entries<M>, input: F, location: &'static Location<'static>) -> Self {
        Self {
            creates,
            input,
            quietly: false,
            location,
        }
    }

    /// Insert `value` into `column`, replacing the value the input gives it. The `creating`
    /// hook sees it.
    pub fn set<T>(mut self, column: Column<M, T>, value: T) -> Self
    where
        T: IntoExpr + Clone + Send + Sync + 'static,
    {
        self.creates.put(column.name(), value);
        self
    }

    /// Create without dispatching `Created`, as [`without_events`](super::without_events) does.
    pub(crate) const fn quietly(mut self) -> Self {
        self.quietly = true;
        self
    }
}

impl<M, F> std::fmt::Debug for PendingCreate<M, F> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PendingCreate")
            .field("sets", &self.creates)
            .field("quietly", &self.quietly)
            .finish_non_exhaustive()
    }
}

impl<M: Model, F: Fill<M> + 'static> IntoFuture for PendingCreate<M, F> {
    type Output = Result<M>;
    type IntoFuture = BoxFuture<'static, Result<M>>;

    fn into_future(self) -> Self::IntoFuture {
        let created = create(self.creates, self.input, self.location);
        if self.quietly {
            Box::pin(super::without_events(created))
        } else {
            Box::pin(created)
        }
    }
}

/// Methods that write through a model query, such as the query of a relation.
impl<M: Model> Builder<M> {
    /// Insert a row from `input`, and return it as the database stored it. Through a relation's
    /// query, such as `post.comments()`, it also sets the foreign key. [`PendingCreate::set`]
    /// sets columns that `input` doesn't have.
    ///
    /// ```no_run
    /// # use laravel::model::{Fill, HasMany, model};
    /// # #[model] #[derive(Clone)] pub struct User { pub id: i64 }
    /// # #[model] #[derive(Clone)] pub struct Post { pub id: i64, #[has_many] pub comments: HasMany<Comment> }
    /// # #[model] #[derive(Clone)] pub struct Comment { pub id: i64, pub post_id: i64, pub user_id: i64, pub body: String }
    /// # #[derive(Fill)] #[fill(Comment)] pub struct NewComment { pub body: String }
    /// # async fn example(post: Post, user: User) -> laravel::Result<()> {
    /// let comment = post
    ///     .comments()
    ///     .create(NewComment { body: "First".into() })
    ///     .set(Comment::user_id, user.id)
    ///     .await?;
    /// assert_eq!(comment.post_id, post.id);
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    /// Fails when a value can't be prepared, when the `creating` hook or a `Created` listener
    /// fails, on query errors, and when a `String` key isn't set.
    #[track_caller]
    pub fn create<F: Fill<M>>(&self, input: F) -> PendingCreate<M, F> {
        PendingCreate::new(self.creates.clone(), input, Location::caller())
    }

    /// [`Self::create`] without dispatching `Created`.
    ///
    /// # Errors
    /// Fails as [`Self::create`] does.
    #[track_caller]
    pub fn create_quietly<F: Fill<M>>(&self, input: F) -> PendingCreate<M, F> {
        self.create(input).quietly()
    }

    /// Insert a row from each of `inputs`, one at a time, as [`Self::create`] does.
    ///
    /// # Errors
    /// Fails as [`Self::create`] does. Rows inserted before the error stay.
    #[track_caller]
    pub fn create_many<F: Fill<M>, I: IntoIterator<Item = F>>(
        &self,
        inputs: I,
    ) -> impl Future<Output = Result<Vec<M>>> + Send + use<M, F, I> {
        let location = Location::caller();
        let creates = self.creates.clone();
        let inputs: Vec<F> = inputs.into_iter().collect();
        async move {
            let mut created = Vec::with_capacity(inputs.len());
            for input in inputs {
                created.push(create(creates.clone(), input, location).await?);
            }
            Ok(created)
        }
    }
}

/// Insert `input` and `creates` after the `creating` hook, with the timestamps and a key. Read the
/// row back from the writer, so the model holds the database's defaults, and dispatch `Created`.
async fn create<M: Model>(creates: Entries<M>, input: impl Fill<M>, location: &'static Location<'static>) -> Result<M> {
    let mut draft = input.draft().await?;
    draft.merge(creates);
    M::creating(&mut draft).await?;

    let mut values = with_timestamps::<M>(draft.values(), crate::now().timestamp());
    let key = M::META.key.name();
    let query = unscoped::<M>().called_at(location);
    let inserted = match values.get(key).cloned() {
        Some(inserted) => {
            query.insert(values).await?;
            inserted
        }
        None => match M::Key::source() {
            KeySource::Database => query.insert_get_id(values, key).await?.into_expr(),
            KeySource::Generated(generated) => {
                values = values.set(key, generated.clone());
                query.insert(values).await?;
                generated.into_expr()
            }
            KeySource::Input => {
                let message = format!("can't create a `{}` without its key `{key}`", M::META.name);
                return Err(crate::abort_with(500, message).at(location));
            }
        },
    };

    let model = query
        .use_write_connection()
        .filter(key_is::<M>(inserted))
        .first()
        .await?
        .ok_or_else(|| {
            let message = format!("can't read the new `{}` back by its key", M::META.name);
            crate::abort_with(500, message).at(location)
        })?;
    fire(Created { model: model.clone() }).await?;

    Ok(model)
}

/// Set the model's timestamp columns to `now`, unless the values already set them.
fn with_timestamps<M: Model>(mut values: Values, now: Timestamp) -> Values {
    for stamp in [M::META.created_at, M::META.updated_at].iter().flatten() {
        if values.get(stamp.name).is_none() {
            values = values.set(stamp.name, now);
        }
    }

    values
}

#[doc(hidden)]
#[track_caller]
pub fn __update_with<'a, M: Model>(
    model: &'a mut M,
    input: impl Fill<M> + 'a,
) -> impl Future<Output = Result<()>> + Send + 'a {
    update_with(model, input, Location::caller())
}

async fn update_with<M: Model>(model: &mut M, input: impl Fill<M>, location: &'static Location<'static>) -> Result<()> {
    let key = key_of(model);
    let before = model.clone();
    input.apply(model).await?;

    save(model, key, before, None, location).await
}

#[doc(hidden)]
#[track_caller]
pub fn __update<'a, M: Model>(
    model: &'a mut M,
    change: impl FnOnce(&mut M) + Send + 'a,
) -> impl Future<Output = Result<()>> + Send + 'a {
    let location = Location::caller();
    async move {
        let key = key_of(model);
        let before = model.clone();
        change(model);

        save(model, key, before, None, location).await
    }
}

/// Write the columns whose values differ from `before`, after the `updating` hook, with
/// `updated_at`, and dispatch `Updated`. `increment` writes its column as an expression instead,
/// unless the hook changed the column's value.
async fn save<M: Model>(
    model: &mut M,
    key: M::Key,
    before: M,
    increment: Option<Increment>,
    location: &'static Location<'static>,
) -> Result<()> {
    let changes = Changes::between(before, model.clone());
    if changes.is_empty() {
        return Ok(());
    }
    model.updating(&changes).await?;
    if changes.undone_by(model) {
        return Ok(());
    }

    let now = crate::now().timestamp();
    if let Some(stamp) = M::META.updated_at {
        (stamp.set)(model, now);
    }
    let changes = changes.to(model.clone());
    let mut values = changes.values();
    if let Some(stamp) = M::META.updated_at {
        values = values.set(stamp.name, now);
    }
    if let Some(increment) = increment
        && changes
            .iter()
            .any(|change| change.column == increment.column && change.new == increment.value)
    {
        values = values.set(increment.column, increment.expr);
    }
    unscoped::<M>()
        .called_at(location)
        .filter(key_is::<M>(key))
        .update(values)
        .await?;

    fire(Updated {
        model: model.clone(),
        changes,
    })
    .await
}

/// The column that `increment` adds to in the database, with the value it gave the model's field.
struct Increment {
    column: &'static str,
    expr: Expr,
    value: Value<'static>,
}

#[doc(hidden)]
#[track_caller]
pub fn __increment<'a, M: Model, T>(
    model: &'a mut M,
    column: Column<M, T>,
    amount: T,
) -> impl Future<Output = Result<()>> + Send + 'a
where
    T: Add<Output = T> + Clone + IntoExpr + Send + 'a,
{
    let location = Location::caller();
    async move {
        let key = key_of(model);
        let before = model.clone();
        let field = column.__get_mut(model);
        *field = field.clone() + amount.clone();
        let value = M::META
            .columns
            .iter()
            .find(|field| field.name == column.name())
            .map(|field| (field.value)(model).into_owned())
            .expect("a model's column is in its `META`");
        let increment = Increment {
            column: column.name(),
            expr: col(column.name()) + amount,
            value,
        };

        save(model, key, before, Some(increment), location).await
    }
}

#[doc(hidden)]
#[track_caller]
pub fn __delete<M: Model>(model: M) -> impl Future<Output = Result<()>> + Send {
    let location = Location::caller();
    async move {
        delete(model, location).await?;
        Ok(())
    }
}

/// Delete the model's row after the `deleting` hook, dispatch `Deleted`, and return how many rows
/// were deleted.
async fn delete<M: Model>(model: M, location: &'static Location<'static>) -> Result<u64> {
    model.deleting().await?;
    let deleted = unscoped::<M>()
        .called_at(location)
        .filter(key_is::<M>(key_of(&model)))
        .delete()
        .await?;
    fire(Deleted { model }).await?;

    Ok(deleted)
}

#[doc(hidden)]
#[track_caller]
pub fn __destroy<M: Model>(keys: impl IntoIterator<Item = M::Key>) -> impl Future<Output = Result<u64>> + Send {
    let location = Location::caller();
    let models = __query::<M>().find_many(keys);
    async move {
        let mut deleted = 0;
        for model in models.await? {
            deleted += delete(model, location).await?;
        }

        Ok(deleted)
    }
}

#[doc(hidden)]
#[track_caller]
pub fn __fresh<M: Model>(model: &M) -> impl Future<Output = Result<Option<M>>> + Send + use<M> {
    unscoped::<M>().find(key_of(model))
}

#[doc(hidden)]
#[track_caller]
pub fn __refresh<M: Model>(model: &mut M) -> impl Future<Output = Result<()>> + Send + '_ {
    let fresh = unscoped::<M>().find_or_fail(key_of(model));
    async move {
        *model = fresh.await?;
        Ok(())
    }
}

#[doc(hidden)]
#[track_caller]
pub fn __first_or_create<M: Model>(
    condition: impl IntoCondition,
    input: impl Fill<M>,
) -> impl Future<Output = Result<M>> + Send {
    let location = Location::caller();
    let existing = __query::<M>().filter(condition).first();
    async move {
        match existing.await? {
            Some(model) => Ok(model),
            None => create(Entries::default(), input, location).await,
        }
    }
}

#[doc(hidden)]
#[track_caller]
pub fn __create_or_first<M: Model>(
    condition: impl IntoCondition,
    input: impl Fill<M>,
) -> impl Future<Output = Result<M>> + Send {
    let location = Location::caller();
    let existing = __query::<M>()
        .called_at(location)
        .use_write_connection()
        .filter(condition);
    async move {
        let connection = on::<M>().connection()?;
        // A failed statement aborts a PostgreSQL transaction, so inside one the insert gets a savepoint.
        let created = if connection.in_transaction() {
            connection
                .transaction(async move |_| create(Entries::default(), input, location).await)
                .await
        } else {
            create(Entries::default(), input, location).await
        };
        match created {
            Err(error) if crate::db::is_unique_violation(&error) => existing.first().await?.ok_or(error),
            created => created,
        }
    }
}

#[doc(hidden)]
#[track_caller]
pub fn __update_or_create<M: Model>(
    condition: impl IntoCondition,
    input: impl Fill<M>,
) -> impl Future<Output = Result<M>> + Send {
    let location = Location::caller();
    let existing = __query::<M>().filter(condition).first();
    async move {
        let Some(mut model) = existing.await? else {
            return create(Entries::default(), input, location).await;
        };
        update_with(&mut model, input, location).await?;

        Ok(model)
    }
}

#[doc(hidden)]
#[track_caller]
pub fn __upsert<M: Model, F: Fill<M>>(
    rows: impl IntoIterator<Item = F>,
    unique_by: impl Columns<M>,
    updates: impl Columns<M>,
) -> impl Future<Output = Result<u64>> + Send {
    let location = Location::caller();
    let rows: Vec<F> = rows.into_iter().collect();
    let unique_by = unique_by.names();
    let mut updates = updates.names();
    if let Some(stamp) = M::META.updated_at
        && !updates.contains(&stamp.name)
    {
        updates.push(stamp.name);
    }

    async move {
        let now = crate::now().timestamp();
        let key = M::META.key.name();
        let mut values = Vec::with_capacity(rows.len());
        for row in rows {
            let mut row = with_timestamps::<M>(row.draft().await?.values(), now);
            if row.get(key).is_none()
                && let KeySource::Generated(generated) = M::Key::source()
            {
                row = row.set(key, generated);
            }
            values.push(row);
        }

        unscoped::<M>()
            .called_at(location)
            .upsert(values, unique_by, updates)
            .await
    }
}

fn key_of<M: Model>(model: &M) -> M::Key {
    M::META.key.get(model).clone()
}
