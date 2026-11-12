//! Updating models: the builder that `#[model]` wraps, and the write of the changed columns.

use std::ops::{Add, Sub};
use std::panic::Location;

use super::lifecycle::{Changes, Updated, fire};
use super::loaded::Slot;
use super::morph::{IntoMorph, MorphField, MorphSlot};
use super::query::{__query, key_is};
use super::write::{Assignments, FillValue, key_of};
use super::{Column, Fill, ForeignKey, Model};
use crate::Result;
use crate::db::{Expr, IntoExpr, Value, col};
use futures_util::future::BoxFuture;

/// The changes to make to a model, and how to write them. `#[model]` wraps it in the model's
/// update builder, such as `PostUpdate`, which adds a setter per column.
#[doc(hidden)]
#[must_use = "an update does nothing until it's awaited"]
pub struct UpdateBuilder<'a, M: Model> {
    model: &'a mut M,
    values: Assignments<M>,
    /// The columns to add to or subtract from in the database, after the values are set.
    arithmetic: Vec<ApplyArithmetic<M>>,
    /// The `#[belongs_to]` relations to hold the models that the update refers to.
    parents: Vec<SetParent<M>>,
    quietly: bool,
    location: &'static Location<'static>,
}

type ApplyArithmetic<M> = Box<dyn FnOnce(&mut M) -> Arithmetic + Send>;

type SetParent<M> = Box<dyn FnOnce(&mut M) -> Result<()> + Send>;

/// A column that an update adds to or subtracts from in the database, with the value it gave the
/// model's field.
pub(super) struct Arithmetic {
    column: &'static str,
    expr: Expr,
    value: Value<'static>,
}

impl<'a, M: Model> UpdateBuilder<'a, M> {
    #[track_caller]
    pub fn new(model: &'a mut M) -> Self {
        Self::at(model, Assignments::default(), Location::caller())
    }

    pub(super) fn at(model: &'a mut M, values: Assignments<M>, location: &'static Location<'static>) -> Self {
        Self {
            model,
            values,
            arithmetic: Vec::new(),
            parents: Vec::new(),
            quietly: false,
            location,
        }
    }

    /// Set `column` to `value`.
    pub fn set<T, V>(mut self, column: Column<M, T>, value: V) -> Self
    where
        T: IntoExpr + Clone + Send + Sync + 'static,
        V: FillValue<T>,
    {
        self.values.__set(column, value);
        self
    }

    /// Set the values of `input`. Pass `&input` to keep `input`, which clones the filled fields.
    pub fn fill(mut self, input: impl Fill<M>) -> Self {
        input.__fill(&mut self.values);
        self
    }

    /// Set `foreign`, the column of a `#[belongs_to]` relation, to the key of `parent`, and put
    /// `parent` into the relation's `field`.
    pub fn belongs_to<N, K, F, S>(
        mut self,
        foreign: Column<M, F>,
        owner: Column<N, K>,
        parent: &N,
        field: fn(&mut M) -> &mut S,
        relation: &'static str,
    ) -> Self
    where
        N: Model,
        K: Clone + Send + Sync + 'static,
        F: ForeignKey<K> + IntoExpr + Clone + Send + Sync + 'static,
        S: Slot<N, Join = ()>,
    {
        let loaded = parent.clone();
        self.parents
            .push(Box::new(move |model| field(model).fill(vec![(loaded, ())], relation)));
        self.set(foreign, F::__from_key(owner.get(parent).clone()))
    }

    /// Set the type and key columns of the `#[morph_to]` relation `K` to `value`'s, and put
    /// `value` into the relation's field.
    pub fn morph_to<K: MorphField<Parent = M>>(mut self, value: impl IntoMorph<K::Enum>) -> Self {
        let value = value.__morph();
        let (morph, key) = super::morph::columns::<K>(&value);
        self.parents.push(Box::new(move |model| {
            MorphSlot::fill(K::field(model), Some(value), K::NAME)
        }));
        self.set(K::TYPE, morph).set(K::ID, key)
    }

    /// Add `amount` to `column`, as `column = column + amount` in the database, and to the model.
    pub fn increment<T>(self, column: Column<M, T>, amount: T) -> Self
    where
        T: Add<Output = T> + IntoExpr + Clone + Send + Sync + 'static,
    {
        self.arithmetic(
            column,
            |value, amount| value + amount,
            |expr, amount| expr + amount,
            amount,
        )
    }

    /// Subtract `amount` from `column`, as `column = column - amount` in the database, and from
    /// the model.
    pub fn decrement<T>(self, column: Column<M, T>, amount: T) -> Self
    where
        T: Sub<Output = T> + IntoExpr + Clone + Send + Sync + 'static,
    {
        self.arithmetic(
            column,
            |value, amount| value - amount,
            |expr, amount| expr - amount,
            amount,
        )
    }

    fn arithmetic<T>(
        mut self,
        column: Column<M, T>,
        apply: fn(T, T) -> T,
        write: fn(Expr, T) -> Expr,
        amount: T,
    ) -> Self
    where
        T: IntoExpr + Clone + Send + Sync + 'static,
    {
        self.arithmetic.push(Box::new(move |model: &mut M| {
            let field = column.__get_mut(model);
            *field = apply(field.clone(), amount.clone());
            let value = M::META
                .columns
                .iter()
                .find(|field| field.name == column.name())
                .map(|field| (field.value)(model).into_owned())
                .expect("a model's column is in its `META`");
            Arithmetic {
                column: column.name(),
                expr: write(col(column.name()), amount),
                value,
            }
        }));
        self
    }

    /// Update without dispatching `Updated`, as [`without_events`](super::without_events) does.
    /// The `updating` hook still runs.
    pub fn quietly(mut self) -> Self {
        self.quietly = true;
        self
    }
}

impl<'a, M: Model> IntoFuture for UpdateBuilder<'a, M> {
    type Output = Result<()>;
    type IntoFuture = BoxFuture<'a, Result<()>>;

    fn into_future(self) -> Self::IntoFuture {
        let Self {
            model,
            values,
            arithmetic,
            parents,
            quietly,
            location,
        } = self;
        let updated = async move {
            let key = key_of(model);
            let before = model.clone();
            let mut set = Vec::new();
            for value in values.resolve().await? {
                set.push(value.column());
                value.apply(model);
            }
            for parent in parents {
                parent(model)?;
            }
            let arithmetic = arithmetic
                .into_iter()
                .map(|arithmetic| arithmetic(model))
                .filter(|arithmetic| !set.contains(&arithmetic.column))
                .collect();

            save(model, key, before, arithmetic, location).await
        };
        if quietly {
            Box::pin(super::without_events(updated))
        } else {
            Box::pin(updated)
        }
    }
}

impl<M: Model> std::fmt::Debug for UpdateBuilder<'_, M> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("UpdateBuilder")
            .field("model", &M::META.name)
            .field("values", &self.values)
            .field("arithmetic", &self.arithmetic.len())
            .field("parents", &self.parents.len())
            .field("quietly", &self.quietly)
            .finish()
    }
}

/// Write the columns whose values differ from `before`, after the `updating` hook, with
/// `updated_at` unless the update or the hook set it, and dispatch `Updated`. A column of
/// `arithmetic` is written as its expression instead, unless the hook changed the column's value.
pub(super) async fn save<M: Model>(
    model: &mut M,
    key: M::Key,
    before: M,
    arithmetic: Vec<Arithmetic>,
    location: &'static Location<'static>,
) -> Result<()> {
    (M::META.keep_ciphertexts)(model, &before);
    let changes = Changes::between(before, model.clone());
    if changes.is_empty() {
        return Ok(());
    }
    model.updating(&changes).await?;
    if changes.undone_by(model) {
        return Ok(());
    }

    let stamp = M::META
        .updated_at
        .filter(|stamp| !changes.changed_by(model, stamp.name))
        .map(|stamp| {
            let now = super::now();
            (stamp.set)(model, now);
            (stamp.name, now)
        });
    let changes = changes.to(model.clone());
    let mut values = changes.values();
    if let Some((column, now)) = stamp {
        values = values.set(column, now);
    }
    for arithmetic in arithmetic {
        let unchanged_by_hook = changes
            .iter()
            .any(|change| change.column == arithmetic.column && change.new == arithmetic.value);
        if unchanged_by_hook {
            values = values.set(arithmetic.column, arithmetic.expr);
        }
    }
    __query::<M>()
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
