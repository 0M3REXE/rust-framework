//! Typed column tokens: `User::email` as a `Column<User, String>`.

use std::fmt;
use std::marker::PhantomData;
use std::sync::Arc;

use super::Model;
use crate::db::{Condition, Direction, Expr, IntoColumn, IntoExpr, Nullable, Order, Selection, col};

/// A column of model `M` whose values have type `T`, such as `User::email`. `#[model]` adds one
/// per field.
///
/// It works wherever a query takes a column, such as `order_by`, `add_select`, and `pluck`, as the
/// column qualified with the model's table. Its comparisons take only values of the column's type:
///
/// ```no_run
/// # async fn example() -> laravel::Result<()> {
/// use laravel::model::model;
/// use laravel::time::Timestamp;
///
/// #[model]
/// #[derive(Clone)]
/// pub struct Post {
///     pub id: i64,
///     pub title: String,
///     pub votes: i64,
///     pub published_at: Option<Timestamp>,
///     pub created_at: Timestamp,
///     pub updated_at: Timestamp,
/// }
///
/// let posts = Post::query()
///     .filter(Post::title.starts_with("Laravel") & Post::votes.ge(10))
///     .filter(!Post::published_at.is_null() & Post::updated_at.gt(Post::created_at))
///     .order_by(Post::votes.desc())
///     .get()
///     .await?;
/// # Ok(()) }
/// ```
///
/// A value of another type doesn't compile:
///
/// ```compile_fail
/// # use laravel::model::model;
/// # #[model] #[derive(Clone)] pub struct User { pub id: i64 }
/// let condition = User::id.eq("x");
/// ```
///
/// Only a column of an `Option` type has `is_null`:
///
/// ```compile_fail
/// # use laravel::model::model;
/// # #[model] #[derive(Clone)] pub struct User { pub id: i64, pub name: String }
/// let condition = User::name.is_null();
/// ```
///
/// Only a text column has `like` and its relatives:
///
/// ```compile_fail
/// # use laravel::model::model;
/// # #[model] #[derive(Clone)] pub struct User { pub id: i64, pub votes: i64 }
/// let condition = User::votes.contains("1");
/// ```
pub struct Column<M, T> {
    name: &'static str,
    get: fn(&M) -> &T,
    get_mut: fn(&mut M) -> &mut T,
    model: PhantomData<fn() -> (M, T)>,
}

impl<M, T> Clone for Column<M, T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<M, T> Copy for Column<M, T> {}

impl<M, T> fmt::Debug for Column<M, T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_tuple("Column").field(&self.name).finish()
    }
}

impl<M, T> Column<M, T> {
    #[doc(hidden)]
    pub const fn __new(name: &'static str, get: fn(&M) -> &T, get_mut: fn(&mut M) -> &mut T) -> Self {
        Self {
            name,
            get,
            get_mut,
            model: PhantomData,
        }
    }

    /// The column's name, without the table.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        self.name
    }

    /// The model's value of this column.
    pub(crate) fn get<'a>(&self, model: &'a M) -> &'a T {
        (self.get)(model)
    }

    #[doc(hidden)]
    pub fn __get_mut<'a>(&self, model: &'a mut M) -> &'a mut T {
        (self.get_mut)(model)
    }
}

impl<M: Model, T> Column<M, T> {
    /// `=`.
    pub fn eq(self, value: impl ComparableTo<T>) -> Condition
    where
        T: Send + Sync + 'static,
    {
        let typed = value.__typed();
        let condition = self.expr().eq(value.into_expr());
        match typed {
            Some(typed) => condition.typed(Arc::new(typed)),
            None => condition,
        }
    }

    /// `<>`.
    pub fn ne(self, value: impl ComparableTo<T>) -> Condition {
        self.expr().ne(value.into_expr())
    }

    /// `<`.
    pub fn lt(self, value: impl ComparableTo<T>) -> Condition {
        self.expr().lt(value.into_expr())
    }

    /// `<=`.
    pub fn le(self, value: impl ComparableTo<T>) -> Condition {
        self.expr().le(value.into_expr())
    }

    /// `>`.
    pub fn gt(self, value: impl ComparableTo<T>) -> Condition {
        self.expr().gt(value.into_expr())
    }

    /// `>=`.
    pub fn ge(self, value: impl ComparableTo<T>) -> Condition {
        self.expr().ge(value.into_expr())
    }

    /// `in (...)`. An empty list matches no rows.
    pub fn is_in(self, values: impl IntoIterator<Item: ComparableTo<T>>) -> Condition {
        let values: Vec<Expr> = values.into_iter().map(IntoExpr::into_expr).collect();
        self.expr().is_in(values)
    }

    /// `between low and high`.
    pub fn between(self, low: impl ComparableTo<T>, high: impl ComparableTo<T>) -> Condition {
        self.expr().between(low.into_expr(), high.into_expr())
    }

    /// Order by this column, ascending.
    pub const fn asc(self) -> ColumnOrder<M, T> {
        ColumnOrder {
            column: self,
            direction: Direction::Asc,
        }
    }

    /// Order by this column, descending.
    pub const fn desc(self) -> ColumnOrder<M, T> {
        ColumnOrder {
            column: self,
            direction: Direction::Desc,
        }
    }

    /// The column as an expression, qualified with the model's table, such as `"users"."email"`.
    pub fn expr(self) -> Expr {
        col(format!("{}.{}", M::META.table, self.name))
    }
}

impl<M: Model, T> Column<M, Option<T>> {
    /// `is null`. Negate it with `!` for `is not null`.
    pub fn is_null(self) -> Condition {
        self.expr().is_null()
    }
}

macro_rules! text_matches {
    ($($column:ty),*) => { $(
        impl<M: Model> Column<M, $column> {
            /// A `like` match with a pattern in which `%` matches any text and `_` matches one
            /// character. PostgreSQL ignores case. MySQL and SQLite ignore case with their default
            /// collations, and SQLite only for ASCII letters.
            pub fn like(self, pattern: impl AsRef<str>) -> Condition {
                self.expr().like(pattern.as_ref().to_owned())
            }

            /// Whether the value starts with `text`. `%` and `_` in `text` match only themselves,
            /// and case is ignored as for [`Self::like`].
            pub fn starts_with(self, text: impl AsRef<str>) -> Condition {
                self.expr().like_text("", text.as_ref(), "%")
            }

            /// Whether the value ends with `text`, as for [`Self::starts_with`].
            pub fn ends_with(self, text: impl AsRef<str>) -> Condition {
                self.expr().like_text("%", text.as_ref(), "")
            }

            /// Whether the value contains `text`, as for [`Self::starts_with`].
            pub fn contains(self, text: impl AsRef<str>) -> Condition {
                self.expr().like_text("%", text.as_ref(), "%")
            }
        }
    )* };
}

text_matches!(String, Option<String>);

impl<M: Model, T> IntoExpr for Column<M, T> {
    fn into_expr(self) -> Expr {
        self.expr()
    }
}

impl<M: Model, T> IntoColumn for Column<M, T> {
    fn into_column(self) -> Expr {
        self.expr()
    }
}

impl<M: Model, T> From<Column<M, T>> for Expr {
    fn from(column: Column<M, T>) -> Self {
        column.expr()
    }
}

impl<M: Model, T> From<Column<M, T>> for Order {
    fn from(column: Column<M, T>) -> Self {
        column.expr().asc()
    }
}

/// A model column with a direction, such as `Post::published_at.desc()`. It works wherever a query
/// takes an [`Order`], and keeps the column's type for
/// [`cursor_paginate`](crate::db::Builder::cursor_paginate).
pub struct ColumnOrder<M, T> {
    column: Column<M, T>,
    direction: Direction,
}

impl<M: Model, T> fmt::Debug for ColumnOrder<M, T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ColumnOrder")
            .field("column", &self.column.name)
            .field("direction", &self.direction)
            .finish()
    }
}

impl<M: Model, T> From<ColumnOrder<M, T>> for Order {
    fn from(order: ColumnOrder<M, T>) -> Self {
        order.column.expr().order(order.direction)
    }
}

/// The columns a model's [`cursor_paginate`](crate::db::Builder::cursor_paginate) orders by: one
/// column or a tuple of them, each ascending, as `Post::id`, or with a direction, as
/// `Post::id.desc()`.
///
/// A cursor can't place a row whose ordered column is NULL, so a column of an `Option` type
/// doesn't compile:
///
/// ```compile_fail
/// # use laravel::model::model;
/// # use laravel::time::Timestamp;
/// # #[model] #[derive(Clone)] pub struct Post { pub id: i64, pub published_at: Option<Timestamp> }
/// let posts = Post::query().cursor_paginate(15, (Post::published_at.desc(), Post::id.desc()));
/// ```
#[diagnostic::on_unimplemented(
    message = "`cursor_paginate` can't order by `{Self}`",
    label = "expected columns of `{M}` that can't be NULL",
    note = "a cursor can't place a row whose ordered column is NULL, so order by columns that aren't an `Option`, such as `(Post::created_at.desc(), Post::id.desc())`"
)]
pub trait CursorOrder<M> {
    /// The ordering, first column first.
    fn orders(self) -> Vec<Order>;
}

#[diagnostic::do_not_recommend]
impl<M: Model, T: Nullable> CursorOrder<M> for Column<M, T> {
    fn orders(self) -> Vec<Order> {
        vec![self.into()]
    }
}

#[diagnostic::do_not_recommend]
impl<M: Model, T: Nullable> CursorOrder<M> for ColumnOrder<M, T> {
    fn orders(self) -> Vec<Order> {
        vec![self.into()]
    }
}

macro_rules! cursor_orders {
    ($($item:ident),+) => {
        #[diagnostic::do_not_recommend]
        impl<M, $($item: CursorOrder<M>),+> CursorOrder<M> for ($($item,)+) {
            #[expect(non_snake_case, reason = "the bindings take the type parameters' names")]
            fn orders(self) -> Vec<Order> {
                let ($($item,)+) = self;
                let mut orders = Vec::new();
                $(orders.extend($item.orders());)+
                orders
            }
        }
    };
}

cursor_orders!(A, B);
cursor_orders!(A, B, C);
cursor_orders!(A, B, C, D);

impl<M: Model, T> From<Column<M, T>> for Selection {
    fn from(column: Column<M, T>) -> Self {
        column.expr().into()
    }
}

/// A value that a column of type `T` compares with: a `T`, a reference to one, or another column
/// of type `T`. A column of `Option<T>` also compares with a `T` and with `None`. Text columns
/// take `&str`, and integer columns take any integer type.
#[diagnostic::on_unimplemented(
    message = "a `{T}` column can't be compared with `{Self}`",
    label = "expected a value of the column's type",
    note = "compare a column with a value of its own type, or use `col(..)` for an untyped comparison"
)]
pub trait ComparableTo<T>: IntoExpr {
    /// The value as the column's type, when it is one, which a find-or-create's create reads.
    #[doc(hidden)]
    fn __typed(&self) -> Option<T> {
        None
    }
}

impl<T: IntoExpr + Clone> ComparableTo<T> for T {
    fn __typed(&self) -> Option<T> {
        Some(self.clone())
    }
}

impl<'a, T: Clone> ComparableTo<T> for &'a T
where
    &'a T: IntoExpr,
{
    fn __typed(&self) -> Option<T> {
        Some((*self).clone())
    }
}

impl<T: IntoExpr + Clone> ComparableTo<Option<T>> for T {
    fn __typed(&self) -> Option<Option<T>> {
        Some(Some(self.clone()))
    }
}

impl<'a, T: Clone> ComparableTo<Option<T>> for &'a T
where
    &'a T: IntoExpr,
{
    fn __typed(&self) -> Option<Option<T>> {
        Some(Some((*self).clone()))
    }
}

impl ComparableTo<String> for &str {
    fn __typed(&self) -> Option<String> {
        Some((*self).to_owned())
    }
}

impl ComparableTo<Option<String>> for &str {
    fn __typed(&self) -> Option<Option<String>> {
        Some(Some((*self).to_owned()))
    }
}

impl<N: Model, T> ComparableTo<T> for Column<N, T> {}

impl<N: Model, T> ComparableTo<Option<T>> for Column<N, T> {}

impl<N: Model, T> ComparableTo<T> for Column<N, Option<T>> {}

macro_rules! comparable_integers {
    ($($column:ty: $($value:ty),*;)*) => { $( $(
        impl ComparableTo<$column> for $value {
            fn __typed(&self) -> Option<$column> {
                <$column>::try_from(*self).ok()
            }
        }
        impl ComparableTo<Option<$column>> for $value {
            fn __typed(&self) -> Option<Option<$column>> {
                <$column>::try_from(*self).ok().map(Some)
            }
        }
    )* )* };
}

comparable_integers! {
    i16: i8, i32, i64, u8, u16, u32, u64;
    i32: i8, i16, i64, u8, u16, u32, u64;
    i64: i8, i16, i32, u8, u16, u32, u64;
    u16: i8, i16, i32, i64, u8, u32, u64;
    u32: i8, i16, i32, i64, u8, u16, u64;
    u64: i8, i16, i32, i64, u8, u16, u32;
}

impl ComparableTo<f32> for f64 {}
impl ComparableTo<Option<f32>> for f64 {}
impl ComparableTo<f64> for f32 {
    fn __typed(&self) -> Option<f64> {
        Some(f64::from(*self))
    }
}
impl ComparableTo<Option<f64>> for f32 {
    fn __typed(&self) -> Option<Option<f64>> {
        Some(Some(f64::from(*self)))
    }
}
