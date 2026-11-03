//! What runs around a model's writes: hooks, events, and the global scope.

use std::any::Any;
use std::fmt;
use std::marker::PhantomData;
use std::sync::Arc;

use super::{Column, Model};
use crate::Result;
use crate::db::{Builder, Expr, IntoExpr, Value, Values};

/// Code that runs before a model's writes, and a filter on every query of the model.
///
/// Every method has a default that does nothing. `#[model]` implements the defaults unless the
/// model is declared `#[model(hooks)]`, which says that you implement `Hooks` yourself:
///
/// ```no_run
/// use laravel::db::Builder;
/// use laravel::model::{Draft, Hooks, model};
/// use laravel::str::Str;
///
/// #[model(hooks)]
/// #[derive(Clone)]
/// pub struct Post {
///     pub id: i64,
///     pub team_id: i64,
///     pub title: String,
///     pub slug: String,
///     pub locked: bool,
/// }
///
/// impl Hooks for Post {
///     async fn creating(post: &mut Draft<Self>) -> laravel::Result<()> {
///         if let Some(slug) = post.get(Post::title).map(|title| title.slug()) {
///             post.set(Post::slug, slug);
///         }
///         Ok(())
///     }
///
///     async fn deleting(&self) -> laravel::Result<()> {
///         laravel::abort_if(self.locked, 409)
///     }
///
///     fn global_scope(query: Builder<Self>) -> Builder<Self> {
///         query.filter(Post::team_id.eq(1))
///     }
/// }
/// ```
///
/// An `Err` from `creating`, `updating`, or `deleting` stops the write, and the caller gets the
/// error. Hooks run for one model's writes: `create` and the functions built on it, `update_with`,
/// `update`, `increment`, `delete`, and `destroy`. Query writes such as `User::query().filter(..).delete()`,
/// `insert`, and `upsert` run no hooks.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is declared `#[model(hooks)]` but doesn't implement `Hooks`",
    label = "expected `impl Hooks for {Self}`",
    note = "implement `laravel::model::Hooks` for `{Self}`, or remove `hooks` from `#[model(..)]`"
)]
pub trait Hooks: Sized + Send + Sync + 'static {
    /// Runs before `create` inserts a row, with the values it's about to insert. Change them with
    /// [`Draft::set`]. The key, when the database or Rust generates it, and the timestamps aren't
    /// in the draft yet.
    ///
    /// # Errors
    /// An error stops the insert, and `create` returns it.
    fn creating(_draft: &mut Draft<Self>) -> impl Future<Output = Result<()>> + Send {
        async { Ok(()) }
    }

    /// Runs before `update`, `update_with`, or `increment` writes, with the model as changed and the columns that
    /// changed. Changes the hook makes to `self` are written too. When the hook undoes every
    /// change, nothing is written.
    ///
    /// # Errors
    /// An error stops the write, and the caller gets it. The model keeps its changes.
    fn updating(&mut self, _changes: &Changes<Self>) -> impl Future<Output = Result<()>> + Send {
        async { Ok(()) }
    }

    /// Runs before `delete` or `destroy` deletes the model's row.
    ///
    /// # Errors
    /// An error stops the delete, and `delete` returns it.
    fn deleting(&self) -> impl Future<Output = Result<()>> + Send {
        async { Ok(()) }
    }

    /// Add clauses to every query of the model: `query()`, `find`, relation queries, eager loads,
    /// relation filters such as `has`, and route model binding. `without_global_scope()` removes
    /// them from one query. Writes by key, `fresh`, and `refresh` skip the scope.
    ///
    /// # Panics
    /// A model query panics when the scope adds anything besides filters, joins, and orderings,
    /// because `without_global_scope()` couldn't remove it.
    fn global_scope(query: Builder<Self>) -> Builder<Self> {
        query
    }
}

/// The values that `create` is about to insert, which [`Hooks::creating`] reads and changes.
///
/// It holds the columns that the `Fill` value fills, and the foreign key when the model is
/// created through a relation, such as `user.posts().create(..)`.
pub struct Draft<M> {
    entries: Vec<Entry>,
    model: PhantomData<fn() -> M>,
}

struct Entry {
    column: &'static str,
    value: Arc<dyn Any + Send + Sync>,
    encode: fn(&(dyn Any + Send + Sync)) -> Expr,
}

impl<M> Draft<M> {
    /// The value for `column`, or `None` when the insert leaves the column out.
    #[must_use]
    pub fn get<T: 'static>(&self, column: Column<M, T>) -> Option<&T> {
        self.entries
            .iter()
            .find(|entry| entry.column == column.name())
            .and_then(|entry| entry.value.downcast_ref())
    }

    /// Insert `value` into `column`, replacing a value the draft already has.
    pub fn set<T>(&mut self, column: Column<M, T>, value: T)
    where
        T: IntoExpr + Clone + Send + Sync + 'static,
    {
        self.put(column.name(), value);
    }

    pub(crate) fn put<T: IntoExpr + Clone + Send + Sync + 'static>(&mut self, column: &'static str, value: T) {
        let entry = Entry {
            column,
            value: Arc::new(value),
            encode: encode::<T>,
        };
        match self.entries.iter_mut().find(|existing| existing.column == column) {
            Some(existing) => *existing = entry,
            None => self.entries.push(entry),
        }
    }

    /// Set each of `other`'s columns, replacing a column this already has.
    pub(crate) fn merge(&mut self, other: Self) {
        for entry in other.entries {
            match self.entries.iter_mut().find(|existing| existing.column == entry.column) {
                Some(existing) => *existing = entry,
                None => self.entries.push(entry),
            }
        }
    }

    pub(crate) fn values(&self) -> Values {
        self.entries.iter().fold(Values::new(), |values, entry| {
            values.set(entry.column, (entry.encode)(&*entry.value))
        })
    }
}

fn encode<T: IntoExpr + Clone + 'static>(value: &(dyn Any + Send + Sync)) -> Expr {
    value
        .downcast_ref::<T>()
        .expect("an entry encodes the type it holds")
        .clone()
        .into_expr()
}

impl<M> Default for Draft<M> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            model: PhantomData,
        }
    }
}

impl<M> Clone for Draft<M> {
    fn clone(&self) -> Self {
        Self {
            entries: self
                .entries
                .iter()
                .map(|entry| Entry {
                    column: entry.column,
                    value: Arc::clone(&entry.value),
                    encode: entry.encode,
                })
                .collect(),
            model: PhantomData,
        }
    }
}

impl<M> fmt::Debug for Draft<M> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_list()
            .entries(self.entries.iter().map(|entry| entry.column))
            .finish()
    }
}

/// The columns that an update of a model `M` changes, with their values before and after.
///
/// ```no_run
/// # use laravel::model::model;
/// # #[model] #[derive(Clone)] pub struct User { pub id: i64, pub email: String }
/// use laravel::event::{Event, listener};
/// use laravel::model::Updated;
///
/// #[listener]
/// async fn reverify(event: Event<Updated<User>>) -> laravel::Result<()> {
///     if event.changes.has(User::email) {
///         // ...
///     }
///     Ok(())
/// }
/// ```
pub struct Changes<M> {
    changes: Vec<Change>,
    model: PhantomData<fn() -> M>,
}

/// One column of [`Changes`].
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    /// The column's name.
    pub column: &'static str,
    /// The value before the update.
    pub old: Value<'static>,
    /// The value the update writes.
    pub new: Value<'static>,
}

impl<M: Model> Changes<M> {
    /// The columns whose values in `model` differ from `before`, which holds a value per column.
    pub(crate) fn between(before: &[Value<'static>], model: &M) -> Self {
        let changes = M::META
            .columns
            .iter()
            .zip(before)
            .filter_map(|(field, old)| {
                let new = (field.value)(model);
                (new != *old).then(|| Change {
                    column: field.name,
                    old: old.clone(),
                    new: new.into_owned(),
                })
            })
            .collect();

        Self {
            changes,
            model: PhantomData,
        }
    }
}

impl<M> Changes<M> {
    /// Whether `column` changed.
    #[must_use]
    pub fn has<T>(&self, column: Column<M, T>) -> bool {
        self.get(column).is_some()
    }

    /// The value `column` had, when it changed.
    #[must_use]
    pub fn old<T>(&self, column: Column<M, T>) -> Option<&Value<'static>> {
        self.get(column).map(|change| &change.old)
    }

    /// The value written to `column`, when it changed.
    #[must_use]
    #[expect(
        clippy::new_ret_no_self,
        reason = "`new` reads the new value, as `old` reads the old one"
    )]
    pub fn new<T>(&self, column: Column<M, T>) -> Option<&Value<'static>> {
        self.get(column).map(|change| &change.new)
    }

    /// Whether no column changed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }

    /// The changed columns, in field order.
    pub fn iter(&self) -> std::slice::Iter<'_, Change> {
        self.changes.iter()
    }

    fn get<T>(&self, column: Column<M, T>) -> Option<&Change> {
        self.changes.iter().find(|change| change.column == column.name())
    }

    pub(crate) fn values(&self) -> Values {
        self.changes.iter().fold(Values::new(), |values, change| {
            values.set(change.column, change.new.clone())
        })
    }
}

impl<'a, M> IntoIterator for &'a Changes<M> {
    type Item = &'a Change;
    type IntoIter = std::slice::Iter<'a, Change>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<M> Clone for Changes<M> {
    fn clone(&self) -> Self {
        Self {
            changes: self.changes.clone(),
            model: PhantomData,
        }
    }
}

impl<M> fmt::Debug for Changes<M> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_list().entries(&self.changes).finish()
    }
}

/// The event that `create`, and the functions that create through it, dispatch after inserting
/// a model.
///
/// ```no_run
/// # use laravel::model::model;
/// # #[model] #[derive(Clone)] pub struct User { pub id: i64, pub email: String }
/// use laravel::event::{Event, listener};
/// use laravel::model::Created;
///
/// #[listener(after_commit)]
/// async fn send_welcome(event: Event<Created<User>>) -> laravel::Result<()> {
///     let address = &event.model.email;
///     Ok(())
/// }
/// ```
#[derive(Clone, Debug)]
pub struct Created<M> {
    /// The model, as the database stored it.
    pub model: M,
}

/// The event that `update`, `update_with`, and `increment` dispatch after writing changes. They dispatch none
/// when nothing changed.
#[derive(Clone, Debug)]
pub struct Updated<M> {
    /// The model with its changes.
    pub model: M,
    /// The columns whose values changed, including `updated_at` when the update moved it.
    pub changes: Changes<M>,
}

/// The event that `delete` and `destroy` dispatch after deleting a model's row.
#[derive(Clone, Debug)]
pub struct Deleted<M> {
    /// The model whose row was deleted.
    pub model: M,
}

tokio::task_local! {
    static MUTED: ();
}

/// Run `future` without dispatching model events, such as to seed rows without sending email.
/// Hooks still run.
///
/// ```no_run
/// # use laravel::model::{Fill, model};
/// # #[model] #[derive(Clone)] pub struct User { pub id: i64, pub name: String }
/// # #[derive(Fill)] #[fill(User)] pub struct NewUser { pub name: String }
/// # async fn example() -> laravel::Result<()> {
/// use laravel::model;
///
/// model::without_events(async {
///     User::create(NewUser { name: "Taylor".into() }).await?;
///     Ok::<_, laravel::Error>(())
/// })
/// .await?;
/// # Ok(()) }
/// ```
///
/// Work that `future` spawns with `tokio::spawn` dispatches events as usual.
pub fn without_events<F: Future>(future: F) -> impl Future<Output = F::Output> {
    MUTED.scope((), future)
}

/// Dispatch a model event, unless `without_events` muted them.
pub(super) async fn fire<E: Send + Sync + 'static>(event: E) -> Result<()> {
    if MUTED.try_with(|()| ()).is_ok() {
        return Ok(());
    }

    crate::event::dispatch(event).await
}
