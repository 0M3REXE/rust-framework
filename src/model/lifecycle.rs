//! What runs around a model's writes: hooks, events, and the global scope.

use std::any::Any;
use std::fmt;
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
///     async fn saving(post: &mut Draft<Self>) -> laravel::Result<()> {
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
/// An `Err` from `saving`, `updating`, or `deleting` stops the write, and the caller gets the
/// error. Hooks run for one model's writes: `create` and the functions built on it, `update_with`,
/// `update`, `increment`, `delete`, and `destroy`. Query writes such as `User::query().filter(..).delete()`,
/// `insert`, and `upsert` run no hooks.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is declared `#[model(hooks)]` but doesn't implement `Hooks`",
    label = "expected `impl Hooks for {Self}`",
    note = "implement `laravel::model::Hooks` for `{Self}`, or remove `hooks` from `#[model(..)]`"
)]
pub trait Hooks: Sized + Send + Sync + 'static {
    /// Runs before `create` inserts a row and before `update`, `update_with`, or `increment`
    /// writes changes, with the columns about to be written. Change them with [`Draft::set`].
    /// An update runs it after [`Self::updating`], and only when it writes something.
    ///
    /// The key, when the database or Rust generates it, and the timestamps aren't in the draft.
    ///
    /// # Errors
    /// An error stops the write, and the caller gets it. An update's model keeps its changes.
    fn saving(_draft: &mut Draft<Self>) -> impl Future<Output = Result<()>> + Send {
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

/// The columns that a write of a model `M` is about to write, which [`Hooks::saving`] reads and
/// changes.
///
/// For `create`, it holds the columns that the `Fill` value fills, and the foreign key when the
/// model is created through a relation, such as `user.posts().create(..)`. For an update, it
/// holds the columns that changed, and [`model`](Self::model) returns the model as changed.
pub struct Draft<M> {
    entries: Entries<M>,
    write: Write<M>,
}

/// What a [`Draft`] is for.
enum Write<M> {
    Create,
    /// An update, with the changes it writes.
    Update(Changes<M>),
}

/// Values for columns, by name, such as the foreign key that `create` through a relation sets.
pub(crate) struct Entries<M>(Vec<Entry<M>>);

struct Entry<M> {
    column: &'static str,
    value: Arc<dyn Any + Send + Sync>,
    encode: fn(&(dyn Any + Send + Sync)) -> Expr,
    /// Set the model's field to the value, for an update.
    assign: Option<Assign<M>>,
}

type Assign<M> = Arc<dyn Fn(&mut M) + Send + Sync>;

impl<M> Draft<M> {
    pub(crate) fn creating(entries: Entries<M>) -> Self {
        Self {
            entries,
            write: Write::Create,
        }
    }

    pub(crate) fn updating(changes: Changes<M>) -> Self {
        Self {
            entries: Entries::default(),
            write: Write::Update(changes),
        }
    }

    /// Whether the write is a `create`, rather than an update.
    #[must_use]
    pub const fn is_creating(&self) -> bool {
        matches!(self.write, Write::Create)
    }

    /// For an update, the model with its changes, before `saving` sets anything. `None` for
    /// `create`.
    #[must_use]
    pub fn model(&self) -> Option<&M> {
        self.changes().map(|changes| &changes.after)
    }

    fn changes(&self) -> Option<&Changes<M>> {
        match &self.write {
            Write::Create => None,
            Write::Update(changes) => Some(changes),
        }
    }

    /// The value the write gives `column`, or `None` when it doesn't write the column.
    #[must_use]
    pub fn get<T: 'static>(&self, column: Column<M, T>) -> Option<&T> {
        match self.entries.find(column.name()) {
            Some(entry) => entry.value.downcast_ref(),
            None => self
                .changes()
                .filter(|changes| changes.has(column))
                .map(|changes| changes.new(column)),
        }
    }

    /// Write `value` to `column`, replacing a value the draft already has. An update also sets
    /// the model's field, so the model matches its row.
    pub fn set<T>(&mut self, column: Column<M, T>, value: T)
    where
        T: IntoExpr + Clone + Send + Sync + 'static,
        M: 'static,
    {
        let value = Arc::new(value);
        let field = Arc::clone(&value);
        let assign: Assign<M> = Arc::new(move |model: &mut M| *column.__get_mut(model) = T::clone(&field));
        self.entries.insert(Entry {
            column: column.name(),
            value,
            encode: encode::<T>,
            assign: Some(assign),
        });
    }

    pub(crate) fn values(&self) -> Values {
        self.entries.0.iter().fold(Values::new(), |values, entry| {
            values.set(entry.column, (entry.encode)(&*entry.value))
        })
    }

    /// Whether `saving` set `column`.
    pub(crate) fn sets(&self, column: &str) -> bool {
        self.entries.find(column).is_some()
    }

    /// The values that `saving` set, to set on the model an update writes.
    pub(crate) fn into_entries(self) -> Entries<M> {
        self.entries
    }

    /// Set each column of `entries`, replacing a column the draft already has.
    pub(crate) fn merge(&mut self, entries: Entries<M>) {
        for entry in entries.0 {
            self.entries.insert(entry);
        }
    }
}

impl<M> Entries<M> {
    pub(crate) fn put<T: IntoExpr + Clone + Send + Sync + 'static>(&mut self, column: &'static str, value: T) {
        self.insert(Entry {
            column,
            value: Arc::new(value),
            encode: encode::<T>,
            assign: None,
        });
    }

    /// Set the model's fields to the values that `Draft::set` gave them.
    pub(crate) fn assign(self, model: &mut M) {
        for assign in self.0.into_iter().filter_map(|entry| entry.assign) {
            assign(model);
        }
    }

    fn find(&self, column: &str) -> Option<&Entry<M>> {
        self.0.iter().find(|entry| entry.column == column)
    }

    fn insert(&mut self, entry: Entry<M>) {
        match self.0.iter_mut().find(|existing| existing.column == entry.column) {
            Some(existing) => *existing = entry,
            None => self.0.push(entry),
        }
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
        Self::creating(Entries::default())
    }
}

impl<M> Default for Entries<M> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<M> Clone for Entries<M> {
    fn clone(&self) -> Self {
        Self(
            self.0
                .iter()
                .map(|entry| Entry {
                    column: entry.column,
                    value: Arc::clone(&entry.value),
                    encode: entry.encode,
                    assign: entry.assign.clone(),
                })
                .collect(),
        )
    }
}

impl<M> fmt::Debug for Draft<M> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let changed = self.changes().into_iter().flatten().map(|change| change.column);
        let set = self.entries.0.iter().map(|entry| entry.column);
        formatter
            .debug_list()
            .entries(changed.filter(|column| !self.sets(column)).chain(set))
            .finish()
    }
}

impl<M> fmt::Debug for Entries<M> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_list()
            .entries(self.0.iter().map(|entry| entry.column))
            .finish()
    }
}

/// The columns that an update of a model `M` changes, with the model before and after.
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
///         let previous: &str = event.changes.old(User::email);
///         // ...
///     }
///     Ok(())
/// }
/// ```
pub struct Changes<M> {
    before: M,
    after: M,
    changes: Vec<Change>,
}

/// One column of [`Changes`], with its values as the database stores them.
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
    /// The columns whose values in `after` differ from `before`.
    pub(crate) fn between(before: M, after: M) -> Self {
        let changes = M::META
            .columns
            .iter()
            .filter_map(|field| {
                let (old, new) = ((field.value)(&before), (field.value)(&after));
                (old != new).then(|| Change {
                    column: field.name,
                    old: old.into_owned(),
                    new: new.into_owned(),
                })
            })
            .collect();

        Self { before, after, changes }
    }

    /// The changes from the same model before to `after`.
    pub(crate) fn to(self, after: M) -> Self {
        Self::between(self.before, after)
    }

    /// Whether every column of `model` has its value from before.
    pub(crate) fn undone_by(&self, model: &M) -> bool {
        M::META
            .columns
            .iter()
            .all(|field| (field.value)(&self.before) == (field.value)(model))
    }
}

impl<M> Changes<M> {
    /// Whether `column` changed.
    #[must_use]
    pub fn has<T>(&self, column: Column<M, T>) -> bool {
        self.changes.iter().any(|change| change.column == column.name())
    }

    /// The value `column` had before the update.
    #[must_use]
    pub fn old<T>(&self, column: Column<M, T>) -> &T {
        column.get(&self.before)
    }

    /// The value `column` has after the update.
    #[must_use]
    #[expect(
        clippy::new_ret_no_self,
        reason = "`new` reads the new value, as `old` reads the old one"
    )]
    pub fn new<T>(&self, column: Column<M, T>) -> &T {
        column.get(&self.after)
    }

    /// Whether no column changed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }

    /// The changed columns, in field order, such as to record them in an audit log.
    pub fn iter(&self) -> std::slice::Iter<'_, Change> {
        self.changes.iter()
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

impl<M: Clone> Clone for Changes<M> {
    fn clone(&self) -> Self {
        Self {
            before: self.before.clone(),
            after: self.after.clone(),
            changes: self.changes.clone(),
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
